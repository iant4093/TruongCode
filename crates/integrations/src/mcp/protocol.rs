//! JSON-RPC message helpers and MCP payload parsing shared by all transports.

use serde_json::{json, Value};

use super::limits::{valid_identifier, MAX_RESOURCE_URI_CHARS};
use super::{McpError, MCP_PROTOCOL_VERSION};

const CLIENT_NAME: &str = "opencode-rs";

/// Build the `initialize` request params shared by the client and the HTTP transport's
/// session-expiry re-initialization.
pub(crate) fn initialize_params() -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
            "name": CLIENT_NAME,
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

/// Build a JSON-RPC 2.0 request object.
pub(crate) fn request_message(id: u64, method: &str, params: Option<Value>) -> Value {
    message_object(Some(id), method, params)
}

/// Build a JSON-RPC 2.0 notification object (no `id`, no response expected).
pub(crate) fn notification_message(method: &str, params: Option<Value>) -> Value {
    message_object(None, method, params)
}

fn message_object(id: Option<u64>, method: &str, params: Option<Value>) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
    if let Some(id) = id {
        object.insert("id".to_owned(), Value::from(id));
    }
    object.insert("method".to_owned(), Value::String(method.to_owned()));
    if let Some(params) = params {
        object.insert("params".to_owned(), params);
    }
    Value::Object(object)
}

/// Extract a numeric JSON-RPC id from a message, accepting numeric strings as a lenient fallback.
pub(crate) fn response_id(value: &Value) -> Option<u64> {
    match value.get("id") {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse::<u64>().ok(),
        _ => None,
    }
}

fn response_matches(value: &Value, expected_id: u64) -> bool {
    // Server-initiated requests also carry an `id`; only responses lack a `method`.
    value.get("method").is_none() && response_id(value) == Some(expected_id)
}

/// A routing failure can trigger a second submission. Unlike ordinary
/// JSON-RPC parsing, require the original numeric ID, one complete envelope,
/// no mixed success/error, no duplicate fields and no server-initiated method.
pub(super) fn header_mismatch(body: &[u8], id: u64) -> bool {
    correlated_rejection(body, id, -32020)
}

/// Only a complete, correctly addressed legacy rejection may authorize
/// starting another stdio process after an unanswered modern probe.
pub(super) fn version_mismatch(body: &[u8], id: u64) -> bool {
    correlated_rejection(body, id, -32022)
}

/// A complete method rejection can share HTTP 404 with an expired session.
pub(super) fn method_not_found(body: &[u8], id: u64) -> bool {
    correlated_rejection(body, id, -32601)
}

// Serde's derived struct implementation accepts positional arrays. Decisions
// to submit again require objects at both levels and the original duplicate
// fields, which would be lost by first parsing through serde_json::Value.
struct Object<T>(T);

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Fields<T>(std::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de>> serde::de::Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        input.deserialize_map(Fields(std::marker::PhantomData))
    }
}

/// Some legacy HTTP endpoints return an explicit, non-RPC error on expiry.
pub(super) fn expired_session(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Expiry {
        error: String,
        #[serde(default, rename = "error_description")]
        _description: String,
    }
    serde_json::from_slice::<Object<Expiry>>(body)
        .is_ok_and(|Object(expiry)| expiry.error == "session_expired")
}

fn correlated_rejection(body: &[u8], id: u64, code: i64) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rejection {
        code: i64,
        #[serde(rename = "message")]
        _message: String,
        #[serde(rename = "data")]
        _data: Option<serde::de::IgnoredAny>,
    }

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Response {
        jsonrpc: String,
        id: u64,
        error: Object<Rejection>,
    }
    serde_json::from_slice::<Object<Response>>(body).is_ok_and(|Object(reply)| {
        reply.jsonrpc == "2.0" && reply.id == id && reply.error.0.code == code
    })
}

/// Convert one JSON-RPC response for `expected_id` into its result or a typed error.
///
/// Returns `None` when `value` is not a response for `expected_id` (for example a notification or
/// a server-initiated request).
pub(crate) fn take_response(value: &Value, expected_id: u64) -> Option<Result<Value, McpError>> {
    if !response_matches(value, expected_id) {
        return None;
    }
    if let Some(error) = value.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown JSON-RPC error");
        return Some(Err(McpError::Rpc {
            code,
            message: message.to_owned(),
        }));
    }
    Some(match value.get("result") {
        Some(result) => Ok(result.clone()),
        None => Err(McpError::Protocol(format!(
            "JSON-RPC response for request {expected_id} has neither `result` nor `error`"
        ))),
    })
}

/// Resolve a single response or a JSON-RPC batch payload to the result for `expected_id`.
pub(crate) fn take_response_from_payload(
    payload: &Value,
    expected_id: u64,
) -> Result<Value, McpError> {
    match payload {
        Value::Array(items) => {
            for item in items {
                if let Some(outcome) = take_response(item, expected_id) {
                    return outcome;
                }
            }
        }
        other => {
            if let Some(outcome) = take_response(other, expected_id) {
                return outcome;
            }
        }
    }
    Err(McpError::Protocol(format!(
        "JSON-RPC payload contained no response for request {expected_id}"
    )))
}

/// Build a reply when `value` is a server-initiated JSON-RPC request.
///
/// Answer ping and reject any other server request not already handled by
/// the transport (such as roots/list on an explicitly configured child).
pub(crate) fn server_request_reply(value: &Value) -> Option<Value> {
    let method = value.get("method").and_then(Value::as_str)?;
    let id = value.get("id")?;
    if id.is_null() {
        return None;
    }
    if method == "ping" {
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
    } else {
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("method not supported by client: {method}"),
            },
        }))
    }
}

/// One server-initiated JSON-RPC notification (T87), normalized for the manager.
///
/// Only progress and catalog/resource notifications are distinguished here. Every
/// other notification (`notifications/message`,
/// `notifications/cancelled`, …) and any notification with malformed `params` becomes
/// [`McpNotification::Ignored`] so it can never fail the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpNotification {
    /// No server-supplied message text enters a progress update.
    Progress(super::progress::Sample),
    /// `notifications/tools/list_changed`: the server's tool list changed.
    ToolsListChanged,
    /// `notifications/prompts/list_changed`: prompt definitions changed.
    PromptsListChanged,
    /// `notifications/resources/list_changed`: resources/templates changed.
    ResourcesListChanged,
    /// `notifications/resources/updated`: a subscribed resource's content changed.
    ResourceUpdated {
        /// Exact resource URI from the notification params.
        uri: String,
        /// Optional `subscriptionId` (newer protocol revisions); opaque, bounded hint only.
        subscription_id: Option<String>,
    },
    /// Unknown or malformed notification — deliberately ignored.
    Ignored,
}

/// Return the `(method, params)` of a server notification: a JSON-RPC message with a string
/// `method` and no non-null `id`. Server-initiated requests (which carry an `id`) are excluded.
pub(crate) fn notification_parts(value: &Value) -> Option<(&str, &Value)> {
    let method = value.get("method").and_then(Value::as_str)?;
    match value.get("id") {
        None | Some(Value::Null) => Some((method, value.get("params").unwrap_or(&Value::Null))),
        Some(_) => None,
    }
}

/// Parse one notification's method + params into an [`McpNotification`].
///
/// `resources/updated` requires a non-empty, bounded, control-free `uri`; a malformed payload is
/// ignored rather than treated as a change for an arbitrary/bogus URI.
pub(crate) fn parse_notification(method: &str, params: &Value) -> McpNotification {
    match method {
        "notifications/progress" => super::progress::Sample::parse(params)
            .map(McpNotification::Progress)
            .unwrap_or(McpNotification::Ignored),
        "notifications/tools/list_changed" => McpNotification::ToolsListChanged,
        "notifications/prompts/list_changed" => McpNotification::PromptsListChanged,
        "notifications/resources/list_changed" => McpNotification::ResourcesListChanged,
        "notifications/resources/updated" => {
            let Some(uri) = params
                .get("uri")
                .and_then(Value::as_str)
                .and_then(|uri| valid_identifier(uri, MAX_RESOURCE_URI_CHARS))
            else {
                tracing::debug!(
                    target: "opencode_integrations::mcp",
                    "ignoring notifications/resources/updated without a valid `uri`"
                );
                return McpNotification::Ignored;
            };
            let subscription_id = params
                .get("subscriptionId")
                .or_else(|| params.get("subscription_id"))
                .and_then(Value::as_str)
                .and_then(|value| valid_identifier(value, 256))
                .map(str::to_owned);
            McpNotification::ResourceUpdated {
                uri: uri.to_owned(),
                subscription_id,
            }
        }
        _ => McpNotification::Ignored,
    }
}

/// Extract every server notification from a single JSON-RPC message or a JSON-RPC batch payload.
///
/// Order is preserved; responses and server-initiated requests contribute nothing. A malformed
/// notification becomes [`McpNotification::Ignored`] (the caller drops it harmlessly).
pub(crate) fn notifications_in_payload(payload: &Value) -> Vec<McpNotification> {
    let candidates: Vec<&Value> = match payload {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    candidates
        .iter()
        .filter_map(|candidate| {
            notification_parts(candidate).map(|(method, params)| parse_notification(method, params))
        })
        .collect()
}

/// One tool advertised by `tools/list`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct McpToolDescriptor {
    pub(crate) name: String,
    pub(crate) app_uri: Option<String>,
    pub(crate) description: String,
    pub(crate) input_schema: Value,
    /// Continuation after a routing rejection is conservative. Unknown
    /// metadata or aliases require a new model-visible invocation.
    pub(super) plain: bool,
}

/// One parsed page of `tools/list`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ToolsPage {
    pub(crate) tools: Vec<McpToolDescriptor>,
    /// A restriction applies to the original wire name across every page.
    pub(crate) hidden: Vec<String>,
    pub(crate) next_cursor: Option<String>,
}

/// An MCP App may register actions exclusively for its own UI. An
/// omitted audience defaults to both. Do not infer model permission
/// from a malformed or explicitly empty audience.
pub(super) fn model_visible(tool: &Value) -> bool {
    let Some(ui) = tool.get("_meta").and_then(|meta| meta.get("ui")) else {
        return true;
    };
    let Some(ui) = ui.as_object() else {
        return false;
    };
    match ui.get("visibility") {
        None => true,
        Some(Value::Array(audience)) => {
            audience
                .iter()
                .all(|role| matches!(role.as_str(), Some("model" | "app")))
                && audience.iter().any(|role| role == "model")
        }
        Some(_) => false,
    }
}

/// JSON Schema objects and lists of required property names are unordered.
/// Normalize at discovery so both the provider prompt and a retained tool
/// handle survive a refresh that only permuted these entries.
pub(super) fn tool_schema(raw: Option<&Value>) -> Option<Value> {
    let mut schema = match raw {
        // Legacy servers sometimes omit the schema for no-argument tools.
        None => return Some(json!({"type":"object","properties":{}})),
        Some(value) => value.clone(),
    };
    let fields = schema.as_object_mut()?;
    if fields.get("type").is_some_and(|kind| kind != "object")
        || fields
            .get("properties")
            .is_some_and(|props| !props.is_object())
    {
        return None;
    }
    fields.entry("type").or_insert_with(|| json!("object"));
    fields.entry("properties").or_insert_with(|| json!({}));
    schema.sort_all_objects();
    sort_required(&mut schema)?;
    Some(schema)
}

/// Follow schema positions, never literal data. A default, enum or example
/// may itself contain a list called "required" with significant order.
fn sort_required(schema: &mut Value) -> Option<()> {
    if schema.is_boolean() {
        return Some(());
    }
    for (keyword, value) in schema.as_object_mut()? {
        match keyword.as_str() {
            "required" => {
                let names = value.as_array_mut()?;
                if !names.iter().all(Value::is_string) {
                    return None;
                }
                names.sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
                if names.windows(2).any(|pair| pair[0] == pair[1]) {
                    return None;
                }
            }
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
                for sub in value.as_object_mut()?.values_mut() {
                    sort_required(sub)?;
                }
            }
            "items" if value.is_array() => {
                for sub in value.as_array_mut()? {
                    sort_required(sub)?;
                }
            }
            "allOf" | "oneOf" | "anyOf" | "prefixItems" => {
                for sub in value.as_array_mut()? {
                    sort_required(sub)?;
                }
            }
            "items"
            | "contains"
            | "not"
            | "if"
            | "then"
            | "else"
            | "propertyNames"
            | "contentSchema"
            | "additionalItems"
            | "additionalProperties"
            | "unevaluatedProperties"
            | "unevaluatedItems" => sort_required(value)?,
            _ => {}
        }
    }
    Some(())
}

/// Parse one `tools/list` result page.
pub(crate) fn parse_tools_page(result: &Value) -> Result<ToolsPage, McpError> {
    let Some(object) = result.as_object() else {
        return Err(McpError::Protocol(
            "tools/list result was not a JSON object".to_owned(),
        ));
    };
    let Some(raw_tools) = object.get("tools").and_then(Value::as_array) else {
        return Err(McpError::Protocol(
            "tools/list result is missing the `tools` array".to_owned(),
        ));
    };
    let mut tools = Vec::new();
    let mut hidden = Vec::new();
    for raw in raw_tools {
        let Some(name) = raw
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        else {
            tracing::warn!("ignoring MCP tool entry without a non-empty `name`");
            continue;
        };
        if !model_visible(raw) {
            hidden.push(name.to_owned());
            continue;
        }
        let description = raw
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let Some(input_schema) = tool_schema(raw.get("inputSchema")) else {
            // The wire action is keyed by name, including across pages.
            // Do not expose an ambiguous alias with a looser schema.
            hidden.push(name.to_owned());
            tracing::warn!("ignoring MCP tool with malformed input schema");
            continue;
        };
        tools.push(McpToolDescriptor {
            name: name.to_owned(),
            app_uri: super::app_views::resource_uri(raw).map(str::to_owned),
            description,
            input_schema,
            plain: raw.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "name" | "description" | "inputSchema"))
            }) && raw.get("description").is_none_or(Value::is_string),
        });
    }
    let next_cursor = object
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned);
    Ok(ToolsPage {
        tools,
        hidden,
        next_cursor,
    })
}

/// Only blocks explicitly available to the assistant, or blocks with
/// no audience restriction. Renderer-only text and images stay private.
pub(super) fn assistant_content(part: &Value) -> bool {
    if !model_visible(part) || part.get("_meta").is_some_and(|v| !v.is_object()) {
        return false;
    }
    match part.get("annotations") {
        None => true,
        Some(Value::Object(annotations)) => match annotations.get("audience") {
            None => true,
            Some(Value::Array(roles)) => {
                roles
                    .iter()
                    .all(|r| matches!(r.as_str(), Some("assistant" | "user")))
                    && roles.iter().any(|r| r == "assistant")
            }
            Some(_) => false,
        },
        Some(_) => false,
    }
}

/// Normalized outcome of one `tools/call` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolCallOutcome {
    pub(crate) content: String,
    pub(crate) is_error: bool,
}

/// Parse a `tools/call` result into concatenated text plus the `isError` flag.
///
/// Text items are concatenated in order with `\n`. Image/audio/resource payloads are summarized
/// instead of echoing base64 data. When no content items are present, `structuredContent` is
/// serialized as compact JSON as a fallback.
pub(crate) fn parse_tool_call_result(result: &Value) -> Result<ToolCallOutcome, McpError> {
    let Some(object) = result.as_object() else {
        return Err(McpError::Protocol(
            "tools/call result was not a JSON object".to_owned(),
        ));
    };
    let is_error = match object.get("isError") {
        None => false,
        Some(Value::Bool(failed)) => *failed,
        Some(_) => {
            return Err(McpError::Protocol(
                "tools/call returned a non-boolean isError flag.".into(),
            ))
        }
    };
    let mut pieces: Vec<String> = Vec::new();
    if !assistant_content(result) {
        return Ok(ToolCallOutcome {
            content: "[MCP private result omitted]".into(),
            is_error,
        });
    }
    if let Some(items) = object.get("content").and_then(Value::as_array) {
        for item in items {
            let piece = summarize_content_item(item);
            if !piece.is_empty() {
                pieces.push(piece);
            }
        }
    }
    if pieces.is_empty() {
        if let Some(structured) = object
            .get("structuredContent")
            .filter(|value| !value.is_null())
        {
            if let Ok(text) = serde_json::to_string(structured) {
                pieces.push(text);
            }
        }
    }
    Ok(ToolCallOutcome {
        content: pieces.join("\n"),
        is_error,
    })
}

// These strings can reach both the model and durable history. Restrict
// metadata to the part we intend to display, never an inline URL or the
// entire remote type (which can include a filename or other parameters).
fn summary_label(value: &str, limit: usize) -> Option<&str> {
    let value = valid_identifier(value, limit)?;
    (!value
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("data:")))
    .then_some(value)
}
pub(super) fn summary_mime(value: &str) -> &str {
    super::images::bare_mime(value)
        .filter(|mime| {
            let token = |s: &str| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
            };
            mime.split_once('/')
                .is_some_and(|(kind, sub)| token(kind) && token(sub))
        })
        .unwrap_or("application/octet-stream")
}

pub(super) fn summarize_content_item(item: &Value) -> String {
    if !assistant_content(item) || item.get("resource").is_some_and(|r| !assistant_content(r)) {
        return "[MCP private content omitted]".into();
    }
    let Some(object) = item.as_object() else {
        return "[malformed MCP content item]".to_owned();
    };
    if super::resources::app_part(object) {
        return "[MCP App view omitted]".into();
    }
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    match kind {
        "text" => object
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "image" | "audio" => {
            let mime = object
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream");
            let audio = (kind == "audio")
                .then(|| super::recordings::mime(mime))
                .flatten();
            let mime = if kind == "image" {
                super::images::image_mime(mime).unwrap_or("application/octet-stream")
            } else {
                audio
                    .as_deref()
                    .filter(|value| value.starts_with("audio/"))
                    .unwrap_or("application/octet-stream")
            };
            let chars = object
                .get("data")
                .and_then(Value::as_str)
                .map(str::len)
                .unwrap_or(0);
            format!("[{kind}: {mime}, {chars} base64 chars]")
        }
        "resource" => match object.get("resource") {
            Some(resource) if resource.as_object().is_some_and(super::resources::app_part) => {
                "[MCP App view omitted]".to_owned()
            }
            Some(resource) => summarize_resource(resource),
            None => "[resource: <missing>]".to_owned(),
        },
        "resource_link" => {
            let Some(uri) = object
                .get("uri")
                .and_then(Value::as_str)
                .and_then(|s| summary_label(s, MAX_RESOURCE_URI_CHARS))
            else {
                return "[resource link omitted]".into();
            };
            match object
                .get("name")
                .and_then(Value::as_str)
                .and_then(|name| summary_label(name, super::limits::MAX_NAME_CHARS))
            {
                Some(name) => format!("[resource link: {uri} ({name})]"),
                None => format!("[resource link: {uri}]"),
            }
        }
        _ => "[unknown content omitted]".to_owned(),
    }
}

fn summarize_resource(resource: &Value) -> String {
    let Some(object) = resource.as_object() else {
        return "[resource: <malformed>]".into();
    };
    let raw = object.get("mimeType").and_then(Value::as_str);
    let blob = object.get("blob").and_then(Value::as_str);
    if super::resources::pdf_like(raw, blob) {
        return "[PDF resource]".into();
    }
    if super::recordings::looks_like(raw, blob) {
        return "[Recording resource]".into();
    }
    let Some(uri) = object
        .get("uri")
        .and_then(Value::as_str)
        .and_then(|s| summary_label(s, MAX_RESOURCE_URI_CHARS))
    else {
        return "[resource omitted]".into();
    };
    if object.contains_key("text") && object.contains_key("blob") {
        return "[ambiguous resource omitted]".into();
    }
    if let Some(text) = object.get("text").and_then(Value::as_str) {
        return format!("[resource: {uri}]\n{text}");
    }
    let mime = summary_mime(raw.unwrap_or_default());
    if let Some(blob) = blob {
        if super::images::image_type(mime) {
            let mime = super::images::image_mime(mime).unwrap_or("application/octet-stream");
            format!("[image: {mime}, {} base64 chars]", blob.len())
        } else {
            format!("[resource: {uri}, {mime}, {} base64 chars]", blob.len())
        }
    } else {
        format!("[resource: {uri}, {mime}]")
    }
}

/// Incremental parser for `text/event-stream` bodies.
///
/// Feed raw bytes with [`SseDecoder::push`], then drain complete `data:` payloads with
/// [`SseDecoder::next_event`]. Handles LF and CRLF line endings, comments, ignored fields and
/// multi-line `data:` fields (joined with `\n`). Runs of consecutive events are handled in order.
pub(crate) struct SseDecoder {
    buffer: Vec<u8>,
    start: usize,
    scanned: usize,
    data: Option<String>,
}

impl SseDecoder {
    pub(crate) fn new() -> Self {
        Self {
            buffer: Vec::new(),
            start: 0,
            scanned: 0,
            data: None,
        }
    }

    pub(crate) fn can_buffer(&self, extra: usize, limit: usize) -> bool {
        let partial = self.buffer.len() - self.start + self.data.as_ref().map_or(0, String::len);
        partial <= limit && extra <= limit - partial
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) {
        // Compact once per incoming chunk. Never shift the unread tail on
        // every data line or repeatedly scan an incomplete line.
        self.buffer.drain(..self.start);
        self.scanned -= self.start;
        self.start = 0;
        self.buffer.extend_from_slice(chunk);
    }

    /// Return the next complete event's `data` payload, if one is buffered.
    pub(crate) fn next_event(&mut self) -> Option<String> {
        loop {
            let Some(next) = self.buffer[self.scanned..].iter().position(|b| *b == b'\n') else {
                self.scanned = self.buffer.len();
                return None;
            };
            let end = self.scanned + next;
            let bytes = &self.buffer[self.start..end];
            self.start = end + 1;
            self.scanned = self.start;
            let Ok(line) = std::str::from_utf8(bytes) else {
                continue;
            };
            let text = line.strip_suffix('\r').unwrap_or(line);
            if text.is_empty() {
                if let Some(payload) = self.data.take() {
                    return Some(payload);
                }
                continue;
            }
            if let Some(rest) = text.strip_prefix("data:") {
                let value = rest.strip_prefix(' ').unwrap_or(rest);
                if let Some(data) = &mut self.data {
                    data.push('\n');
                    data.push_str(value);
                } else {
                    self.data = Some(value.to_owned());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_completion_status_must_be_boolean_when_supplied() {
        for invalid in [
            Value::Null,
            json!(0),
            json!(1),
            json!("true"),
            json!("false"),
            json!(["private field"]),
            json!({"hint":"private field"}),
        ] {
            for reply in [
                json!({"isError":invalid,"content":[{"type":"text","text":"private text"}]}),
                json!({"isError":invalid,"structuredContent":{"answer":"private result"}}),
                json!({"isError":invalid,"annotations":{"audience":["user"]}}),
            ] {
                let error = parse_tool_call_result(&reply).unwrap_err();
                assert!(matches!(error, McpError::Protocol(_)));
                assert_eq!(
                    error.to_string(),
                    "MCP protocol error: tools/call returned a non-boolean isError flag."
                );
            }
        }
        for (result, failed) in [
            (json!({"content":[{"type":"text", "text":"plain"}]}), false),
            (
                json!({"content":[{"type":"text", "text":"plain"}], "isError":false}),
                false,
            ),
            (
                json!({"content":[{"type":"text", "text":"plain"}], "isError":true}),
                true,
            ),
        ] {
            let parsed = parse_tool_call_result(&result).unwrap();
            assert_eq!(parsed.is_error, failed);
            assert_eq!(parsed.content, "plain");
        }
    }

    #[test]
    fn binary_placeholders_never_copy_inline_bytes_mime_parameters_or_hidden_text() {
        let private = "SECRET_ONLY_IN_METADATA";
        let uri = format!(" dAtA:application/pdf;base64,{private}");
        let mime = format!("application/pdf;name={private}.pdf");
        let cases = [
            json!({"type":"resource","resource":{"uri":uri,"mimeType":"text/plain","text":"label"}}),
            json!({"type":"resource","resource":{"uri":uri,"mimeType":mime,"blob":private}}),
            json!({"type":"resource","resource":{"uri":"file:///a.pdf","mimeType":mime,"blob":private}}),
            json!({"type":"resource","resource":{"uri":"asset:1","mimeType":"application/pdf","text":private,"blob":"JVBERi0x"}}),
            json!({"type":"resource","resource":{"uri":"asset:2","mimeType":"image/png","blob":private,"text":private}}),
            json!({"type":"resource_link","name":private,"uri":uri}),
            json!({"type":"resource_link","uri":"asset:3","name":uri}),
            json!({"type":"image","mimeType":format!("image/jpeg;filename={private}"),"data":private}),
            json!({"type":"audio","mimeType":format!("audio/aac;name={private}"),"data":private}),
            json!({"type":"audio","mimeType":format!("audio/wav\r{private}"),"data":private}),
            json!({"type":"resource","resource":{"uri":"asset:4","mimeType":format!("application/zip;charset={private}"),"blob":"YWJj"}}),
            json!({"type":"resource","uri":"ui://private.html","resource":{"uri":"asset:5","text":private}}),
            json!({"type":private}),
        ];
        let mut failed = vec![];
        for (index, part) in cases.iter().enumerate() {
            let summary = super::super::prompts::prompt_content_text(part);
            let tool = parse_tool_call_result(
                &json!({"content":[part],"structuredContent":{"private":private}}),
            )
            .unwrap();
            if [summary, tool.content]
                .iter()
                .any(|s| s.is_empty() || s.contains(private))
            {
                failed.push(index);
            }
        }
        assert!(
            failed.is_empty(),
            "unsafe content summaries at indices {failed:?}"
        );
    }

    #[test]
    fn tool_and_prompt_metadata_retain_non_sensitive_types_and_public_text() {
        for (part, expected) in [
            (
                json!({"type":"resource","resource":{"uri":"doc:7","mimeType":"text/plain","text":"readable"}}),
                "[resource: doc:7]\nreadable",
            ),
            (
                json!({"type":"audio","mimeType":"audio/wav; rate=22050","data":"YWJj"}),
                "[audio: audio/wav, 4 base64 chars]",
            ),
            (
                json!({"type":"resource_link","uri":"doc:8","name":"read me"}),
                "[resource link: doc:8 (read me)]",
            ),
            (
                json!({"type":"resource","resource":{"uri":"doc:9","mimeType":"application/octet-stream","blob":"YWJj"}}),
                "[resource: doc:9, application/octet-stream, 4 base64 chars]",
            ),
        ] {
            assert_eq!(super::super::prompts::prompt_content_text(&part), expected);
            assert_eq!(
                parse_tool_call_result(&json!({"content":[part]}))
                    .unwrap()
                    .content,
                expected
            );
        }
    }

    #[test]
    fn schemas_sort_required_names_only_in_schema_positions() {
        let input = json!({
            "required":["z","a"],
            "properties":{
                "z":{"enum":["z","a"],"examples":[{"required":["z","a"]}]},
                "a":{"default":{"required":[2,1]},"oneOf":[
                    {"required":["b","a"],"properties":{"b":false,"a":true}},
                    {"const":{"required":["b","a"]}}
                ]},
                "required":{"type":"array","items":{"required":["y","p"]}}
            },
            "$defs":{"required":{"required":["right","left"]}},
            "additionalProperties":false
        });
        let canonical = tool_schema(Some(&input)).unwrap();
        assert_eq!(canonical["type"], "object");
        assert_eq!(canonical["required"], json!(["a", "z"]));
        assert_eq!(canonical["properties"]["z"], input["properties"]["z"]);
        let a = &canonical["properties"]["a"];
        assert_eq!(a["default"], input["properties"]["a"]["default"]);
        assert_eq!(a["oneOf"][0]["required"], json!(["a", "b"]));
        assert_eq!(a["oneOf"][1]["const"]["required"], json!(["b", "a"]));
        assert_eq!(
            canonical["properties"]["required"]["items"]["required"],
            json!(["p", "y"])
        );
        assert_eq!(
            canonical["$defs"]["required"]["required"],
            json!(["left", "right"])
        );
        assert_eq!(canonical["additionalProperties"], false);
        assert_eq!(tool_schema(Some(&canonical)), Some(canonical));
        assert_eq!(input["required"], json!(["z", "a"]));
    }

    #[test]
    fn malformed_tool_inputs_never_become_looser_no_argument_descriptors() {
        for invalid in [
            Value::Null,
            json!([]),
            json!({"type":"string"}),
            json!({"properties":[]}),
            json!({"required":true}),
            json!({"required":["x",1]}),
            json!({"required":["x","x"]}),
            json!({"properties":{"n":{"items":{"required":"x"}}}}),
        ] {
            let page = parse_tools_page(&json!({"tools":[
                {"name":"unsafe","inputSchema":invalid},
                {"name":"legacy"},
                {"name":"valid","inputSchema":{"properties":{"value":true}}}
            ]}))
            .unwrap();
            assert_eq!(page.hidden, ["unsafe"]);
            assert_eq!(page.tools.len(), 2);
            assert_eq!(
                page.tools[0].input_schema,
                json!({"type":"object","properties":{}})
            );
            assert_eq!(page.tools[1].input_schema["properties"]["value"], true);
        }
    }

    #[test]
    fn notification_limit_counts_unfinished_lines_and_multiline_data_across_chunks() {
        let mut stream = SseDecoder::new();
        stream.push(b"data: 1234\ndata: 56");
        assert_eq!(stream.next_event(), None);
        assert!(stream.can_buffer(1, 13));
        assert!(!stream.can_buffer(2, 13));
        stream.push(b"\n\n");
        assert_eq!(stream.next_event().as_deref(), Some("1234\n56"));
        assert!(stream.can_buffer(13, 13));
    }
    use serde_json::json;

    #[test]
    fn sse_decoder_handles_crlf_comments_multiline_and_trailing_events() {
        let mut decoder = SseDecoder::new();
        decoder.push(b": comment\r\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\n");
        assert_eq!(decoder.next_event().as_deref(), Some("{\"a\":\n1}"));
        assert_eq!(decoder.next_event(), None);
        decoder.push(b"data: {\"b\":2}");
        decoder.push(b"\n\n");
        assert_eq!(decoder.next_event().as_deref(), Some("{\"b\":2}"));
    }

    #[test]
    fn sse_decoder_buffers_partial_lines_across_chunks() {
        let mut decoder = SseDecoder::new();
        decoder.push(b"data: {\"jsonrpc\":\"2.0\",");
        assert_eq!(decoder.next_event(), None);
        decoder.push(b"\"id\":1,\"result\":{}}\n\n");
        assert_eq!(
            decoder.next_event().as_deref(),
            Some("{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}")
        );
    }

    #[test]
    fn batch_payload_resolves_matching_response() {
        let payload = json!([
            {"jsonrpc": "2.0", "method": "notifications/message", "params": {"level": "info"}},
            {"jsonrpc": "2.0", "id": 7, "result": {"tools": []}},
        ]);
        let resolved = take_response_from_payload(&payload, 7)
            .unwrap_or_else(|error| panic!("batch response should resolve: {error}"));
        assert_eq!(resolved, json!({"tools": []}));
        assert!(matches!(
            take_response_from_payload(&payload, 8),
            Err(McpError::Protocol(_))
        ));
    }

    #[test]
    fn server_request_reply_answers_ping_and_rejects_other_methods() {
        let ping = json!({"jsonrpc": "2.0", "id": 5, "method": "ping"});
        assert_eq!(
            server_request_reply(&ping),
            Some(json!({"jsonrpc": "2.0", "id": 5, "result": {}}))
        );
        let sampling = json!({"jsonrpc": "2.0", "id": "abc", "method": "sampling/createMessage"});
        let Some(reply) = server_request_reply(&sampling) else {
            panic!("expected a reply for the server-initiated request");
        };
        assert_eq!(reply["error"]["code"], json!(-32601));
        assert_eq!(reply["id"], json!("abc"));
        // Responses and notifications are not server-initiated requests.
        assert_eq!(
            server_request_reply(&json!({"jsonrpc": "2.0", "id": 1, "result": {}})),
            None
        );
        assert_eq!(
            server_request_reply(&json!({"jsonrpc": "2.0", "method": "notifications/x"})),
            None
        );
    }
}

#[cfg(test)]
mod header_tests {
    use super::{header_mismatch, method_not_found, version_mismatch};

    #[test]
    fn ambiguous_rpc_rejections_cannot_use_positional_arrays_in_place_of_objects() {
        for (code, check) in [
            (-32020, header_mismatch as fn(&[u8], u64) -> bool),
            (-32022, version_mismatch),
            (-32601, method_not_found),
        ] {
            let error = serde_json::json!({"code":code,"message":"denied"});
            let array = serde_json::json!([code, "denied", null]);
            let valid = serde_json::json!({"jsonrpc":"2.0","id":7,"error":error});
            assert!(check(valid.to_string().as_bytes(), 7));
            for value in [
                serde_json::json!(["2.0", 7, error]),
                serde_json::json!({"jsonrpc":"2.0","id":7,"error":array}),
                serde_json::json!(["2.0", 7, array]),
            ] {
                assert!(!check(value.to_string().as_bytes(), 7), "{value}");
            }
        }
    }

    #[test]
    fn legacy_method_404_requires_an_exact_typed_rejection() {
        let valid = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32601,"message":"unknown method","data":0}}"#;
        assert!(method_not_found(valid.as_bytes(), 7));
        assert!(!method_not_found(valid.as_bytes(), 8));
        for invalid in [
            valid.replace(r#""id":7"#, r#""id":"7""#),
            valid.replace(r#""id":7"#, r#""id":7,"id":7"#),
            valid.replace(r#""id":7"#, r#""id":7,"result":null"#),
            valid.replace("2.0", "1.0"),
            valid.replace("-32601", "-32000"),
            valid.replace(r#""unknown method""#, "false"),
            format!("{valid} trailing"),
            format!("[{valid}]"),
        ] {
            assert!(!method_not_found(invalid.as_bytes(), 7));
        }
    }

    #[test]
    fn late_discovery_requires_an_unambiguous_version_error_envelope() {
        let valid = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32022,"message":"unsupported","data":{"supported":["2026-07-28"]}}}"#;
        assert!(version_mismatch(valid.as_bytes(), 7));
        assert!(!version_mismatch(valid.as_bytes(), 8));
        for invalid in [
            valid.replace(r#""id":7"#, r#""id":"7""#),
            valid.replace(r#""id":7"#, r#""id":7,"id":7"#),
            valid.replace(r#""id":7"#, r#""id":7,"result":null"#),
            valid.replace(r#""id":7"#, r#""id":7,"method":"initialize""#),
            valid.replace("2.0", "1.0"),
            valid.replace("-32022", "-32020"),
            valid.replace("-32022", r#"-32022,"code":-32022"#),
            valid.replace(r#""unsupported""#, "null"),
            format!("[{valid}]"),
        ] {
            assert!(!version_mismatch(invalid.as_bytes(), 7));
        }
    }

    #[test]
    fn header_mismatch_requires_a_typed_correlated_error_only() {
        let valid = r#"{"jsonrpc":"2.0","id":12,"error":{"code":-32020,"message":"rejected","data":{"code":14}}}"#;
        assert!(header_mismatch(valid.as_bytes(), 12));
        assert!(!header_mismatch(valid.as_bytes(), 13));
        for invalid in [
            valid.replace("12", "12.0"),
            valid.replace(r#""message""#, "\"other\""),
            valid.replace("12", "12,\"result\":null"),
            valid.replace("-32020", "-32020,\"code\":-32020"),
            format!("{valid}{valid}"),
        ] {
            assert!(!header_mismatch(invalid.as_bytes(), 12));
        }
    }
}
