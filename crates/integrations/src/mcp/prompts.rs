//! MCP prompt definitions, argument validation and `prompts/get` result rendering (T57).
//!
//! Prompts are exposed in the desktop composer as slash commands named
//! `<sanitized server>:<sanitized prompt>` (matching OpenCode's
//! `mcpCommandName`). Choosing a prompt inserts `/server:prompt ` into the
//! draft; the composer parses positional arguments (quoted strings kept
//! whole), validates required arguments and calls `prompts/get` with the
//! declared argument map before sending the rendered result as the next user
//! prompt.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::limits::{
    bound_optional, truncate_utf8, valid_identifier, with_truncation_notice,
    MAX_ARGUMENT_NAME_CHARS, MAX_METADATA_CHARS, MAX_PROMPTS_PER_SERVER, MAX_PROMPT_ARGUMENTS,
    MAX_PROMPT_ARGUMENT_BYTES, MAX_PROMPT_ARGUMENT_CHARS, MAX_PROMPT_MESSAGES,
    MAX_PROMPT_MESSAGE_BYTES, MAX_PROMPT_NAME_CHARS, MAX_PROMPT_TOTAL_BYTES,
};
use super::McpError;

/// One declared argument of an MCP prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptArgument {
    /// Argument name sent in `prompts/get` `arguments`.
    pub name: String,
    /// Optional human-readable description from the server.
    pub description: Option<String>,
    /// True when the prompt declares the argument as required.
    pub required: bool,
}

/// One MCP prompt advertised by `prompts/list`, namespaced by server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptInfo {
    /// Configured server name that owns the prompt (sent as the lookup key).
    pub server: String,
    /// Original prompt name sent in `prompts/get`.
    pub name: String,
    /// Optional display title from the server.
    pub title: Option<String>,
    /// Optional one-line description from the server (bounded).
    pub description: Option<String>,
    /// Declared arguments, in server order.
    pub arguments: Vec<McpPromptArgument>,
    /// Unique composer slash-command name without the leading `/`:
    /// `<sanitized server>:<sanitized prompt>` with `_2`, `_3`, ... appended on collision.
    pub command: String,
}

impl McpPromptInfo {
    /// Optional title/description line suitable for a composer row.
    pub fn display_description(&self) -> String {
        match (&self.description, &self.title) {
            (Some(description), _) => description.clone(),
            (None, Some(title)) => title.clone(),
            (None, None) => format!("MCP prompt from {}", self.server),
        }
    }

    /// Usage hint without the command name, e.g. `<topic> [style]`.
    pub fn argument_hint(&self) -> String {
        self.arguments
            .iter()
            .map(|argument| {
                if argument.required {
                    format!("<{}>", argument.name)
                } else {
                    format!("[{}]", argument.name)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Full usage line for error messages, e.g. `/demo:review <topic> [style]`.
    pub fn usage(&self) -> String {
        let hint = self.argument_hint();
        if hint.is_empty() {
            format!("/{}", self.command)
        } else {
            format!("/{} {hint}", self.command)
        }
    }
}

fn visible(part: &Value) -> bool {
    super::protocol::assistant_content(part)
        && !part.as_object().is_some_and(super::resources::app_part)
}

fn visible_message(raw: &Value) -> Option<(McpPromptRole, &Value)> {
    let role = match raw.get("role")?.as_str()? {
        "user" => McpPromptRole::User,
        "assistant" => McpPromptRole::Assistant,
        _ => return None,
    };
    let content = raw.get("content")?;
    if !visible(raw)
        || !visible(content)
        || content.get("resource").is_some_and(|part| !visible(part))
    {
        return None;
    }
    // Older servers return a single literal string. For typed blocks,
    // distinguish an intentionally empty text from a missing text field.
    if !content.is_string() {
        let kind = content.get("type")?.as_str()?;
        if kind.trim().is_empty() || (kind == "text" && !content.get("text")?.is_string()) {
            return None;
        }
    }
    Some((role, content))
}

/// Render one prompt message's content block as model-readable text.
///
/// Text and embedded text resources are kept fully (subject to the caps applied by the
/// caller). Images, audio and binary resources become compact metadata placeholders; they are
/// never echoed as base64 payloads.
pub(crate) fn prompt_content_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    if !content.is_object() {
        return "[malformed MCP prompt content]".to_owned();
    }
    super::protocol::summarize_content_item(content)
}

/// Role of one `prompts/get` message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpPromptRole {
    /// User-authored prompt content.
    User,
    /// Assistant-authored prompt content (rendered with an `Assistant:` prefix).
    Assistant,
}

/// One rendered message returned by `prompts/get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptMessage {
    /// Original message role.
    pub role: McpPromptRole,
    /// Model-readable text (text or embedded text resource; placeholders for media).
    pub content: String,
    /// True when the message content was cut by a size bound.
    pub truncated: bool,
}

/// Result of one `prompts/get` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptResult {
    /// Configured server name.
    pub server: String,
    /// Original prompt name.
    pub name: String,
    /// Optional prompt description echoed by the server.
    pub description: Option<String>,
    /// Parsed messages in server order.
    pub messages: Vec<McpPromptMessage>,
    /// Rendered prompt text: user messages as-is, assistant messages prefixed with
    /// `Assistant: `, messages separated by a blank line.
    pub text: String,
    /// True when any message or the total size was truncated.
    pub truncated: bool,
}

impl McpPromptResult {
    /// Prompt text submitted to the active session: a clear source marker followed by the
    /// rendered messages. OpenCode delivers MCP prompt results as one user prompt; the marker
    /// makes the origin explicit in the transcript and to the model.
    pub fn submission_text(&self) -> String {
        format!(
            "MCP prompt · {}/{}\n\n{}",
            self.server,
            self.name,
            self.text.trim()
        )
    }
}

// These names are sent back to the server. Trimming a value could bind
// the request to a different prompt or a different argument.
fn prompt_key(value: &Value, limit: usize) -> Option<&str> {
    let key = value.as_str()?;
    valid_identifier(key, limit).filter(|valid| *valid == key)
}

/// Parse one `prompts/list` entry into a definition, or `None` when it is malformed.
pub(crate) fn parse_prompt_definition(server: &str, raw: &Value) -> Option<McpPromptInfo> {
    let object = raw.as_object()?;
    if !visible(raw) {
        return None;
    }
    let name = prompt_key(object.get("name")?, MAX_PROMPT_NAME_CHARS)?;
    let title = bound_optional(
        object.get("title").and_then(Value::as_str),
        MAX_METADATA_CHARS,
    );
    let description = bound_optional(
        object.get("description").and_then(Value::as_str),
        MAX_METADATA_CHARS,
    );
    let mut arguments: Vec<McpPromptArgument> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if let Some(items) = object.get("arguments") {
        // Positional input relies on the complete, ordered signature.
        // Skipping one item would shift every subsequent value.
        let items = items.as_array()?;
        if items.len() > MAX_PROMPT_ARGUMENTS {
            return None;
        }
        for item in items {
            if !visible(item) {
                return None;
            }
            let argument = item.as_object()?;
            let argument_name = prompt_key(argument.get("name")?, MAX_ARGUMENT_NAME_CHARS)?;
            if !seen.insert(argument_name.to_owned()) {
                return None;
            }
            arguments.push(McpPromptArgument {
                name: argument_name.to_owned(),
                description: bound_optional(
                    argument.get("description").and_then(Value::as_str),
                    MAX_METADATA_CHARS,
                ),
                required: match argument.get("required") {
                    Some(flag) => flag.as_bool()?,
                    None => false,
                },
            });
        }
    }
    let command = format!(
        "{}:{}",
        super::sanitize_server_name(server),
        sanitize_prompt_component(name)
    );
    Some(McpPromptInfo {
        server: server.to_owned(),
        name: name.to_owned(),
        title,
        description,
        arguments,
        command,
    })
}

/// Parse a full `prompts/list` item list (all pages concatenated).
///
/// Invalid entries are skipped (logged at debug level, once per server at most for the
/// generic reason) and duplicate prompt names keep the first occurrence. The result is
/// capped at [`MAX_PROMPTS_PER_SERVER`].
pub(crate) fn parse_prompt_definitions(server: &str, items: &[Value]) -> Vec<McpPromptInfo> {
    let mut prompts: Vec<McpPromptInfo> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut skipped = 0usize;
    for item in items {
        if prompts.len() >= MAX_PROMPTS_PER_SERVER {
            skipped += 1;
            continue;
        }
        let Some(prompt) = parse_prompt_definition(server, item) else {
            skipped += 1;
            continue;
        };
        if !seen.insert(prompt.name.clone()) {
            skipped += 1;
            continue;
        }
        prompts.push(prompt);
    }
    if skipped > 0 {
        tracing::debug!(
            target: "opencode_integrations::mcp",
            server = %server,
            skipped,
            "skipped malformed, duplicate or over-limit MCP prompt entries"
        );
    }
    prompts
}

/// Assign unique composer command names across all connected servers.
///
/// The first prompt keeps `<server>:<prompt>`; later prompts whose command collides get
/// `_2`, `_3`, ... appended to the command (not to the raw prompt name).
pub(crate) fn assign_unique_commands(prompts: &mut [McpPromptInfo]) {
    let mut used: BTreeSet<String> = BTreeSet::new();
    for prompt in prompts.iter_mut() {
        let base = prompt.command.clone();
        let mut candidate = base.clone();
        let mut suffix = 2u64;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
        prompt.command = candidate;
    }
}

fn sanitize_prompt_component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "prompt".to_owned()
    } else {
        sanitized
    }
}

/// Validate a `prompts/get` argument map against the cached prompt definition.
///
/// * unknown arguments are rejected rather than silently dropped;
/// * required arguments must be present (an explicitly supplied empty string counts as
///   present, like OpenCode's positional argument handling);
/// * argument count and total size are bounded.
///
/// Errors are user-facing messages without the `MCP prompt` prefix (the manager adds it).
pub(crate) fn validate_prompt_arguments(
    prompt: &McpPromptInfo,
    arguments: &BTreeMap<String, String>,
) -> Result<(), String> {
    let declared: BTreeSet<&str> = prompt
        .arguments
        .iter()
        .map(|argument| argument.name.as_str())
        .collect();
    for key in arguments.keys() {
        if !declared.contains(key.as_str()) {
            let message = if prompt.arguments.is_empty() {
                format!("does not take arguments. Usage: {}", prompt.usage())
            } else {
                format!(
                    "unknown argument `{key}`. Expected: {}. Usage: {}",
                    prompt
                        .arguments
                        .iter()
                        .map(|argument| argument.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    prompt.usage()
                )
            };
            return Err(message);
        }
    }
    let missing: Vec<&str> = prompt
        .arguments
        .iter()
        .filter(|argument| argument.required && !arguments.contains_key(&argument.name))
        .map(|argument| argument.name.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "missing required argument(s): {}. Usage: {}",
            missing.join(", "),
            prompt.usage()
        ));
    }
    if arguments.len() > MAX_PROMPT_ARGUMENTS {
        return Err(format!(
            "too many arguments ({}, maximum {MAX_PROMPT_ARGUMENTS})",
            arguments.len()
        ));
    }
    let total: usize = arguments
        .iter()
        .map(|(key, value)| key.len() + value.len())
        .sum();
    if total > MAX_PROMPT_ARGUMENT_BYTES {
        return Err(format!(
            "arguments exceed the {MAX_PROMPT_ARGUMENT_BYTES}-byte limit"
        ));
    }
    if let Some((key, _)) = arguments
        .iter()
        .find(|(_, value)| value.chars().count() > MAX_PROMPT_ARGUMENT_CHARS)
    {
        return Err(format!(
            "argument `{key}` exceeds the {MAX_PROMPT_ARGUMENT_CHARS}-character limit"
        ));
    }
    Ok(())
}

/// Parse one `prompts/get` result into rendered messages plus the combined prompt text.
pub(crate) fn parse_prompt_result(
    server: &str,
    prompt_name: &str,
    result: &Value,
) -> Result<McpPromptResult, McpError> {
    let Some(object) = result.as_object() else {
        return Err(McpError::Protocol(
            "prompts/get result was not a JSON object".to_owned(),
        ));
    };
    let unavailable = || McpError::Operation {
        server: server.to_owned(),
        operation: "prompts/get",
        message: "No prompt messages are available to the assistant.".to_owned(),
    };
    if !visible(result) || result.get("isError").is_some_and(|flag| flag != false) {
        return Err(unavailable());
    }
    let Some(raw_messages) = object.get("messages").and_then(Value::as_array) else {
        return Err(McpError::Protocol(
            "prompts/get result is missing the `messages` array".to_owned(),
        ));
    };
    if raw_messages.is_empty() {
        return Err(McpError::Operation {
            server: server.to_owned(),
            operation: "prompts/get",
            message: format!("prompt `{prompt_name}` returned no messages"),
        });
    }
    let description = bound_optional(
        object.get("description").and_then(Value::as_str),
        MAX_METADATA_CHARS,
    );
    let mut messages: Vec<McpPromptMessage> = Vec::new();
    let mut remaining = MAX_PROMPT_TOTAL_BYTES;
    let mut truncated = false;
    let mut rendered: Vec<String> = Vec::new();
    for raw in raw_messages {
        if messages.len() >= MAX_PROMPT_MESSAGES {
            truncated = true;
            break;
        }
        if remaining == 0 {
            truncated = true;
            break;
        }
        let Some((role, content)) = visible_message(raw) else {
            truncated = true;
            continue;
        };
        let content = prompt_content_text(content);
        let budget = remaining.min(MAX_PROMPT_MESSAGE_BYTES);
        let (mut text, message_truncated) = truncate_utf8(&content, budget);
        remaining = remaining.saturating_sub(text.len());
        if message_truncated {
            text = with_truncation_notice(text, true, budget);
            truncated = true;
        }
        let rendered_message = match role {
            McpPromptRole::User => text.clone(),
            McpPromptRole::Assistant => format!("Assistant: {text}"),
        };
        rendered.push(rendered_message);
        messages.push(McpPromptMessage {
            role,
            content: text,
            truncated: message_truncated,
        });
    }
    if raw_messages.len() > messages.len() {
        truncated = true;
    }
    if messages.is_empty() {
        return Err(unavailable());
    }
    let mut text = rendered.join("\n\n");
    if truncated {
        text.push_str(
            "\n\n[MCP prompt truncated: some content exceeded the limit or was unavailable]",
        );
    }
    Ok(McpPromptResult {
        server: server.to_owned(),
        name: prompt_name.to_owned(),
        description,
        messages,
        text,
        truncated,
    })
}

/// Bound the raw `instructions` string from an `initialize` result: trimmed and capped at
/// [`super::MAX_INSTRUCTIONS_BYTES`] bytes on a UTF-8 boundary.
pub(crate) fn bound_instructions(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= super::MAX_INSTRUCTIONS_BYTES {
        return Some(trimmed.to_owned());
    }
    // Reserve room for the visible notice so the stored string (content +
    // notice) never exceeds the documented per-server cap.
    let notice = format!(
        "\n[instructions truncated: exceeds the {}-byte limit]",
        super::MAX_INSTRUCTIONS_BYTES
    );
    let budget = super::MAX_INSTRUCTIONS_BYTES.saturating_sub(notice.len());
    let (bounded, _) = truncate_utf8(trimmed, budget);
    Some(format!("{}{notice}", bounded.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prompt() -> McpPromptInfo {
        parse_prompt_definition(
            "demo.server",
            &json!({
                "name": "review",
                "title": "Code Review",
                "description": "Review a topic",
                "arguments": [
                    { "name": "topic", "required": true, "description": "what to review" },
                    { "name": "style", "description": "short or long" }
                ]
            }),
        )
        .expect("valid prompt definition")
    }

    #[test]
    fn prompt_definition_sanitizes_command_and_bounds_metadata() {
        let prompt = prompt();
        assert_eq!(prompt.command, "demo_server:review");
        assert_eq!(prompt.argument_hint(), "<topic> [style]");
        assert_eq!(prompt.usage(), "/demo_server:review <topic> [style]");
        assert!(parse_prompt_definition("x", &json!({ "name": "" })).is_none());
        assert!(parse_prompt_definition("x", &json!({ "name": "a\nb" })).is_none());
        let long = parse_prompt_definition(
            "x",
            &json!({ "name": "p", "description": "d".repeat(5000) }),
        )
        .expect("long description still parses");
        assert!(long.description.expect("description").chars().count() <= MAX_METADATA_CHARS);
    }

    #[test]
    fn prompt_signature_rejects_partial_or_shifted_argument_lists() {
        let mut too_many = (0..=MAX_PROMPT_ARGUMENTS)
            .map(|i| json!({"name":format!("field{i}"),"required":i==MAX_PROMPT_ARGUMENTS}))
            .collect::<Vec<_>>();
        for invalid in [
            Value::Null,
            json!({"name":"topic"}),
            json!("not a list"),
            json!([null,{"name":"style"}]),
            json!([1,{"name":"style"}]),
            json!([{"required":true},{"name":"style"}]),
            json!([{"name":"","required":true},{"name":"style"}]),
            json!([{"name":"display\nname"},{"name":"style"}]),
            json!([{"name":"shifted "},{"name":"style"}]),
            json!([{"name":"長".repeat(MAX_ARGUMENT_NAME_CHARS+1)},{"name":"style"}]),
            json!([{"name":"topic","required":null}]),
            json!([{"name":"topic","required":"false"}]),
            json!([{"name":"topic","required":0}]),
            json!([{"name":"topic"},{"name":"topic","required":true}]),
            json!(too_many),
        ] {
            let bad = json!({"name":"bad","arguments":invalid});
            assert!(
                parse_prompt_definition("server", &bad).is_none(),
                "{invalid}"
            );
            let accepted = parse_prompt_definitions("server", &[bad, json!({"name":"safe"})]);
            assert_eq!(accepted.len(), 1);
            assert_eq!(accepted[0].command, "server:safe");
        }
        too_many.pop();
        let exact =
            parse_prompt_definition("server", &json!({"name":"all","arguments":too_many})).unwrap();
        assert_eq!(exact.arguments.len(), MAX_PROMPT_ARGUMENTS);
        assert!(validate_prompt_arguments(&exact, &BTreeMap::new()).is_ok());
    }

    #[test]
    fn prompt_signature_keeps_exact_wire_keys_order_and_omitted_optional_fields() {
        for name in [" renamed", "trailing ", "changed\n"] {
            assert!(parse_prompt_definition("server", &json!({"name":name})).is_none());
        }
        let label = "朝".repeat(MAX_ARGUMENT_NAME_CHARS);
        let parsed = parse_prompt_definition(
            "server",
            &json!({
                "name":"review", "arguments":[
                    {"name":"Topic","required":true,"description":"Primary value"},
                    {"name":"topic","required":false},
                    {"name":label}
                ],
                "extra":{"name":"extension"}
            }),
        )
        .unwrap();
        assert_eq!(
            parsed.arguments[0].description.as_deref(),
            Some("Primary value")
        );
        assert_eq!(parsed.argument_hint(), format!("<Topic> [topic] [{label}]"));
        assert!(validate_prompt_arguments(
            &parsed,
            &BTreeMap::from([("Topic".into(), String::new())])
        )
        .is_ok());
        assert!(validate_prompt_arguments(
            &parsed,
            &BTreeMap::from([("topic".into(), String::new())])
        )
        .is_err());
        for item in [
            json!({"name":"ping"}),
            json!({"name":"ping","arguments":[]}),
        ] {
            assert!(parse_prompt_definition("server", &item)
                .unwrap()
                .arguments
                .is_empty());
        }
    }

    #[test]
    fn argument_validation_rejects_missing_and_unknown_with_usage() {
        let prompt = prompt();
        let mut args = BTreeMap::new();
        let missing = validate_prompt_arguments(&prompt, &args).expect_err("missing required");
        assert!(
            missing.contains("missing required argument(s): topic"),
            "{missing}"
        );
        assert!(
            missing.contains("Usage: /demo_server:review <topic> [style]"),
            "{missing}"
        );
        args.insert("topic".to_owned(), "diff".to_owned());
        assert!(validate_prompt_arguments(&prompt, &args).is_ok());
        args.insert("bogus".to_owned(), "x".to_owned());
        let unknown = validate_prompt_arguments(&prompt, &args).expect_err("unknown argument");
        assert!(unknown.contains("unknown argument `bogus`"), "{unknown}");
        let no_args = parse_prompt_definition("demo", &json!({ "name": "ping" })).expect("prompt");
        let mut extra = BTreeMap::new();
        extra.insert("x".to_owned(), "1".to_owned());
        let message = validate_prompt_arguments(&no_args, &extra).expect_err("takes no arguments");
        assert!(message.contains("does not take arguments"), "{message}");
    }

    #[test]
    fn prompt_response_shape_never_relabels_unknown_roles_or_loses_text_silently() {
        for bad in [
            json!({"content":"private answer"}),
            json!({"role":"system","content":"private answer"}),
            json!({"role":"User","content":"private answer"}),
            json!({"role":null,"content":"private answer"}),
            json!({"role":["user"],"content":"private answer"}),
            json!({"role":"user","content":null}),
            json!({"role":"user","content":[]}),
            json!({"role":"user","content":{"text":"private answer"}}),
            json!({"role":"user","content":{"type":"text"}}),
            json!({"role":"user","content":{"type":"text","text":null}}),
            json!({"role":"user","content":{"type":"text","text":["private answer"]}}),
            json!({"role":"assistant","content":{"type":"text","text":{"private":"answer"}}}),
        ] {
            let error =
                parse_prompt_result("demo", "review", &json!({"messages":[bad]})).unwrap_err();
            assert!(error
                .to_string()
                .contains("No prompt messages are available"));
            assert!(!error.to_string().contains("private"));
            let mixed = parse_prompt_result(
                "demo",
                "review",
                &json!({"messages":[
                    {"role":"assistant","content":"safe before"},
                    bad,
                    {"role":"user","content":{"type":"text","text":"safe after"}}
                ]}),
            )
            .unwrap();
            assert!(mixed.truncated);
            assert_eq!(mixed.messages.len(), 2);
            assert_eq!(mixed.messages[0].role, McpPromptRole::Assistant);
            assert_eq!(mixed.messages[1].role, McpPromptRole::User);
            assert!(mixed
                .text
                .starts_with("Assistant: safe before\n\nsafe after\n\n[MCP prompt truncated"));
            assert!(!mixed.submission_text().contains("private"));
        }
    }

    #[test]
    fn prompt_response_shape_preserves_valid_raw_and_typed_text() {
        let prompt = parse_prompt_result(
            "demo",
            "review",
            &json!({"messages":[
                {"role":"user","content":"初めまして"},
                {"role":"assistant","content":{"type":"text","text":"legacy and typed"}},
                {"role":"user","content":{"type":"text","text":""}},
            ]}),
        )
        .unwrap();
        assert!(!prompt.truncated);
        assert_eq!(prompt.messages.len(), 3);
        assert_eq!(prompt.text, "初めまして\n\nAssistant: legacy and typed\n\n");
    }

    #[test]
    fn prompt_result_renders_roles_text_resources_and_media_placeholders() {
        let result = json!({
            "description": "A prompt",
            "messages": [
                { "role": "user", "content": { "type": "text", "text": "hello" } },
                {
                    "role": "assistant",
                    "content": {
                        "type": "resource",
                        "resource": { "uri": "file:///a.txt", "mimeType": "text/plain", "text": "embedded body" }
                    }
                },
                { "role": "user", "content": { "type": "image", "mimeType": "image/png", "data": "QUJDRA==" } },
                {
                    "role": "user",
                    "content": {
                        "type": "resource",
                        "resource": { "uri": "file:///b.bin", "mimeType": "application/octet-stream", "blob": "QUJDRA==" }
                    }
                }
            ]
        });
        let parsed = parse_prompt_result("demo", "review", &result).expect("parse prompt result");
        assert_eq!(parsed.messages.len(), 4);
        assert_eq!(parsed.messages[1].role, McpPromptRole::Assistant);
        assert!(parsed.messages[2]
            .content
            .contains("[image: image/png, 8 base64 chars]"));
        assert!(parsed.messages[3]
            .content
            .contains("[resource: file:///b.bin, application/octet-stream, 8 base64 chars]"));
        assert!(parsed.text.contains("hello"));
        assert!(parsed
            .text
            .contains("Assistant: [resource: file:///a.txt]\nembedded body"));
        assert!(parsed
            .submission_text()
            .starts_with("MCP prompt · demo/review\n\n"));
        assert!(!parsed.submission_text().contains("QUJDRA=="));
    }

    #[test]
    fn prompt_metadata_never_exposes_restricted_commands_or_arguments() {
        for mut restricted in [
            json!({"_meta":{"ui":{"visibility":["app"]}}}),
            json!({"annotations":{"audience":["user"]}}),
            json!({"annotations":{"audience":["assistant",null]}}),
        ] {
            restricted["name"] = json!("private");
            assert!(parse_prompt_definition("demo", &restricted).is_none());
            assert!(parse_prompt_definition(
                "demo",
                &json!({"name":"safe","arguments":[restricted]})
            )
            .is_none());
            let mut response = restricted;
            response["messages"] = json!([{"role":"user","content":"private text"}]);
            let err = parse_prompt_result("demo", "review", &response).unwrap_err();
            assert!(!err.to_string().contains("private"));
        }
    }

    #[test]
    fn prompt_result_truncates_oversized_content_utf8_safely() {
        let big = "é".repeat(MAX_PROMPT_TOTAL_BYTES);
        let result =
            json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": big } }] });
        let parsed = parse_prompt_result("demo", "big", &result).expect("parse big prompt");
        assert!(parsed.truncated);
        assert!(parsed.text.is_char_boundary(parsed.text.len()));
        assert!(parsed.text.len() <= MAX_PROMPT_TOTAL_BYTES + 200);
        assert!(parsed.text.contains("MCP prompt truncated"));
        let empty = parse_prompt_result("demo", "empty", &json!({ "messages": [] }));
        assert!(matches!(empty, Err(McpError::Operation { .. })));
    }

    #[test]
    fn instructions_are_trimmed_and_bounded() {
        assert_eq!(bound_instructions(None), None);
        assert_eq!(bound_instructions(Some("   \n ")), None);
        assert_eq!(
            bound_instructions(Some("  use me  ")).as_deref(),
            Some("use me")
        );
        let huge = "x".repeat(super::super::MAX_INSTRUCTIONS_BYTES + 100);
        let bounded = bound_instructions(Some(&huge)).expect("bounded instructions");
        assert!(bounded.len() < super::super::MAX_INSTRUCTIONS_BYTES + 100);
        assert!(bounded.contains("instructions truncated"));
    }

    #[test]
    fn unique_command_names_resolve_collisions() {
        let mut prompts = vec![prompt(), prompt(), prompt()];
        assign_unique_commands(&mut prompts);
        assert_eq!(prompts[0].command, "demo_server:review");
        assert_eq!(prompts[1].command, "demo_server:review_2");
        assert_eq!(prompts[2].command, "demo_server:review_3");
    }
}
