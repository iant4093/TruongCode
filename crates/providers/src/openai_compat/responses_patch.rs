//! Freeform editing on verified OpenAI Responses routes only. The custom
//! wire format never grants execution rights. The runner still dispatches
//! the same registered tool, with the same JSON, approval and path checks.

use std::collections::{HashMap, HashSet};

use opencode_core::{CompletionRequest, Message, MessagePart, Role};
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) const NAME: &str = "apply_patch";
pub(super) const MAX_INPUT: usize = 1024 * 1024;
pub(super) const MAX_CALLS: usize = 8;
// A terminal event can contain all calls, encrypted reasoning and JSON escapes.
pub(super) const MAX_EVENT: usize = 16 * 1024 * 1024;

// https://developers.openai.com/api/docs/guides/function-calling#custom-tools
// Consume entire prefixed lines with non-empty terminals. No lookarounds,
// ignored whitespace, template expansion or ambiguous optional empty tokens.
const GRAMMAR: &str = r#"start: "*** Begin Patch\n" operation+ "*** End Patch" "\n"?
operation: add | delete | update
add: "*** Add File: " PATH PLUS+
delete: "*** Delete File: " PATH
update: "*** Update File: " PATH (move changes? | changes)
move: "*** Move to: " PATH
changes: HEADER* block (HEADER+ block)* "*** End of File\n"?
block: KEEP* edit (KEEP | edit)*
edit: PLUS | MINUS
PATH: /[^\r\n]+\n/
HEADER: /@@( [^\r\n]+)?\n/
KEEP: / [^\r\n]*\n/
PLUS: /\+[^\r\n]*\n/
MINUS: /-[^\r\n]*\n/
"#;

pub(super) fn tool() -> Value {
    json!({
        "type":"custom", "name":NAME,
        "description":"Send raw patch text between *** Begin Patch and *** End Patch. Use *** Add File: path with + lines, *** Delete File: path, or *** Update File: path with an optional *** Move to: destination and @@ context anchors. Prefix lines with space for context, - for removal and + for insertion. Include enough context to match uniquely. Use *** End of File to anchor a final change. Paths are relative to the workspace.",
        "format":{"type":"grammar","syntax":"lark","definition":GRAMMAR}
    })
}

/// The runner has already selected the model's editing suite, agent policy
/// and mode. Never manufacture an editing tool or replace a different schema.
pub(super) fn session(
    provider: &str,
    endpoint: &str,
    credential: &str,
    request: &CompletionRequest,
) -> Option<Uuid> {
    if provider != "openai"
        || endpoint != "https://api.openai.com/v1/responses"
        || matches!(credential.trim(), "" | "public")
        || !matches!(
            request.model_id.as_str(),
            "gpt-6.3-astra"
                | "gpt-6.2-sol"
                | "gpt-6.1-terra"
                | "gpt-6-luna"
                | "gpt-6-sol"
                | "gpt-5.6"
                | "gpt-5.4-mini"
        )
        || request
            .tools
            .iter()
            .any(|t| matches!(t.name.as_str(), "edit" | "write"))
    {
        return None;
    }
    let mut tools = request.tools.iter().filter(|t| t.name == NAME);
    let parameters = &tools.next()?.parameters;
    let field = parameters["properties"]["patch"].as_object()?;
    if tools.next().is_some()
        || parameters.as_object()?.len() != 4
        || parameters["type"] != "object"
        || parameters["required"] != json!(["patch"])
        || parameters["additionalProperties"] != false
        || parameters["properties"].as_object()?.len() != 1
        || parameters["properties"]["patch"]["type"] != "string"
        || field
            .keys()
            .any(|k| !matches!(k.as_str(), "description" | "type"))
    {
        return None;
    }
    let session = request.messages.first()?.session_id;
    (!session.is_nil() && request.messages.iter().all(|m| m.session_id == session))
        .then_some(session)
}

pub(super) fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn valid_item(item: &Value, added: bool) -> bool {
    // An incomplete item may precede a billed response.incomplete event.
    // The decoder marks it incomplete and never releases its input.
    // Some Responses streams provide only the added/done discriminators.
    // A separate early input.done event never finalizes an output item.
    let status = item.get("status").is_none_or(|status| {
        if added {
            status == "in_progress"
        } else {
            matches!(status.as_str(), Some("completed" | "incomplete"))
        }
    });
    item["name"] == NAME
        && item["id"].as_str().is_some_and(valid_id)
        && item["call_id"].as_str().is_some_and(valid_id)
        && item["id"] != item["call_id"]
        && item["input"].is_string()
        && status
        && item["arguments"].is_null()
        && item["namespace"].is_null()
        && (item["async"].is_null() || item["async"] == false)
        && (item["caller"].is_null() || item["caller"]["type"] == "direct")
}

fn path(header: &str, prefix: &str) -> bool {
    header
        .strip_prefix(prefix)
        .is_some_and(|p| !p.trim().is_empty() && !p.contains(char::is_control))
}

/// Verify the complete line grammar on untrusted wire bytes too. Semantic
/// validation (including file paths and matching anchors) belongs to the
/// actual tool and is never attempted in the provider.
pub(super) fn valid_input(input: &str) -> bool {
    if input.len() > MAX_INPUT || input.contains(['\0', '\r']) {
        return false;
    }
    let mut lines = input
        .strip_suffix('\n')
        .unwrap_or(input)
        .split('\n')
        .peekable();
    if lines.next() != Some("*** Begin Patch") {
        return false;
    }
    let mut operation = false;
    while let Some(header) = lines.next() {
        if header == "*** End Patch" {
            return operation && lines.next().is_none();
        }
        operation = true;
        if path(header, "*** Delete File: ") {
            continue;
        }
        if path(header, "*** Add File: ") {
            if lines.next_if(|s| s.starts_with('+')).is_none() {
                return false;
            }
            while lines.next_if(|s| s.starts_with('+')).is_some() {}
            continue;
        }
        if !path(header, "*** Update File: ") {
            return false;
        }
        let moved = lines.next_if(|s| path(s, "*** Move to: ")).is_some();
        let mut body = false;
        let mut in_block = false;
        let mut edited = false;
        while let Some(line) = lines.next_if(|s| !s.starts_with("*** ")) {
            body = true;
            if line == "@@"
                || line
                    .strip_prefix("@@ ")
                    .is_some_and(|text| !text.is_empty())
            {
                if in_block && !edited {
                    return false;
                }
                in_block = false;
                edited = false;
            } else if line.starts_with(['+', '-', ' ']) {
                in_block = true;
                edited |= !line.starts_with(' ');
            } else {
                return false;
            }
        }
        if edited {
            let _ = lines.next_if_eq(&"*** End of File");
        } else if body || !moved {
            return false;
        }
    }
    false
}

/// Restrict the matching custom output discriminator to a single contiguous
/// batch of correctly paired tool results. Untrusted or incomplete
/// history can always fall back to the ordinary function projection.
pub(super) fn paired_outputs(items: &[Value], following: &[Message]) -> Option<HashSet<String>> {
    let custom = items
        .iter()
        .filter(|item| item["type"] == "custom_tool_call")
        .map(|item| item["call_id"].as_str().map(str::to_owned))
        .collect::<Option<HashSet<_>>>()?;
    if custom.is_empty() {
        return Some(custom);
    }
    let mut calls = HashMap::new();
    for item in items.iter().filter(|v| {
        matches!(
            v["type"].as_str(),
            Some("function_call" | "custom_tool_call")
        )
    }) {
        if calls
            .insert(item["call_id"].as_str()?, item["name"].as_str()?)
            .is_some()
        {
            return None;
        }
    }
    for row in following.iter().take_while(|m| m.role == Role::Tool) {
        for part in &row.parts {
            let MessagePart::ToolResult { call_id, name, .. } = part else {
                return None;
            };
            if calls.remove(call_id.as_str()) != Some(name.as_str()) {
                return None;
            }
        }
    }
    calls.is_empty().then_some(custom)
}

#[cfg(test)]
mod tests;
