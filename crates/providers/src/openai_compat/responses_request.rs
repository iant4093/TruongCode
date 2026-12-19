//! Stateless Responses input. Reuse the existing tool result grouping and
//! media validation while preserving the native order of authenticated items.

use super::{append_messages, CompletionRequest, Message, Scope, WireContent, WireContentPart};
use serde_json::{json, Value};

pub(super) fn encode(request: &CompletionRequest, scope: &Scope) -> Value {
    let mut input = Vec::new();
    let mut start = 0;
    for (index, message) in request.messages.iter().enumerate() {
        if let Some(items) = scope.restore(message) {
            ordinary(&mut input, &request.messages[start..index]);
            input.extend(items);
            start = index + 1;
        }
    }
    ordinary(&mut input, &request.messages[start..]);
    input_body(request, input)
}

fn ordinary(input: &mut Vec<Value>, messages: &[Message]) {
    let mut wire = Vec::new();
    append_messages(&mut wire, messages);
    for message in wire {
        if let Some(call_id) = message.tool_call_id {
            let output = match message.content {
                Some(WireContent::Text(text)) => text,
                _ => String::new(),
            };
            input.push(json!({"type":"function_call_output","call_id":call_id,"output":output}));
            continue;
        }
        let content = match message.content {
            Some(WireContent::Text(text)) if !text.is_empty() => Some(Value::String(text)),
            Some(WireContent::Parts(parts)) => {
                Some(Value::Array(parts.into_iter().map(part).collect()))
            }
            _ => None,
        };
        if let Some(content) = content {
            input.push(json!({"role":message.role,"content":content}));
        }
        for call in message.tool_calls {
            input.push(json!({
                "type":"function_call", "call_id":call.id,
                "name":call.function.name, "arguments":call.function.arguments
            }));
        }
    }
}

fn input_body(request: &CompletionRequest, input: Vec<Value>) -> Value {
    // Existing tools have optional parameters. Do not let the service infer
    // strict schemas and make every optional argument required.
    let tools: Vec<_> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type":"function", "name":tool.name, "description":tool.description,
                "parameters":tool.parameters, "strict":false
            })
        })
        .collect();
    let mut body = json!({
        "model":request.model_id, "instructions":request.system_prompt,
        "stream":true, "store":false, "max_output_tokens":request.max_tokens,
        "include":["reasoning.encrypted_content"],
        "tools":tools
    });
    body["input"] = Value::Array(input);
    if let Some(effort) = request.reasoning_effort {
        body["reasoning"] = json!({"effort":effort,"summary":"auto"});
    } else if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    body
}

fn part(item: WireContentPart) -> Value {
    match item {
        WireContentPart::Text { text } => json!({"type":"input_text","text":text}),
        WireContentPart::ImageUrl { image_url } => {
            json!({"type":"input_image","image_url":image_url.url})
        }
        WireContentPart::File { file } => json!({
            "type":"input_file", "filename":file.filename, "file_data":file.file_data
        }),
    }
}

/// An error can echo all or part of an encrypted input. Keep only known,
/// safe diagnostics. A changed request is eligible for runner recovery only
/// on the server's exact JSON code, never on substrings of the message.
pub(super) fn private_error(status: u16, text: &str, repair_allowed: bool) -> &'static str {
    if matches!(status, 400 | 422) {
        if let Ok(body) = serde_json::from_str::<Value>(text) {
            match body["error"]["code"].as_str() {
                Some("invalid_encrypted_content") if repair_allowed => {
                    return "invalid_encrypted_content"
                }
                Some("invalid_encrypted_content") => {
                    return "Provider rejected the saved reasoning. No retry permitted."
                }
                Some("context_length_exceeded") if repair_allowed => {
                    return "context_length_exceeded"
                }
                _ => {}
            }
        }
    }
    // Preserve pre-stream recovery signals without disclosing any
    // provider-supplied text, even if a relay has no structured error code.
    if matches!(status, 400 | 413 | 422) && repair_allowed {
        let lower = text.to_ascii_lowercase().replace('_', " ");
        if [
            "maximum context length",
            "prompt is too long",
            "input exceeds the context window",
            "input is too long for the context window",
            "context length exceeded",
        ]
        .iter()
        .any(|s| lower.contains(s))
        {
            return "context_length_exceeded";
        }
        let images = [
            "too many images",
            "maximum number of images",
            "image count exceeds",
            "image limit exceeded",
        ]
        .iter()
        .any(|s| lower.contains(s));
        let docs = [
            "too many documents",
            "too many pdf",
            "maximum number of documents",
            "document count exceeds",
            "pdf count exceeds",
            "pdf limit exceeded",
        ]
        .iter()
        .any(|s| lower.contains(s));
        match (images, docs) {
            (true, true) => return "Too many images and documents",
            (true, false) => return "Too many images",
            (false, true) => return "Too many documents",
            _ => {}
        }
    }
    if super::is_free_usage_limit(status, text) {
        return "FreeUsageLimitError";
    }
    match status {
        401 | 403 => "Authentication failed. Check the provider profile and API key.",
        429 => "Responses rate limit reached.",
        _ => "Responses request failed. Error details omitted to protect private history.",
    }
}
