//! Stateless Responses input. Reuse the existing tool result grouping and
//! media validation while preserving the native order of authenticated items.

use super::{
    append_messages, responses_patch, CompletionRequest, Message, PrivateHistory, Scope,
    WireContent, WireContentPart,
};
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) fn encode(
    request: &CompletionRequest,
    scope: &Scope,
) -> Result<Value, super::ProviderError> {
    let (mut input, mut start) = super::native_compaction::restore_input(&request.messages, scope)?;
    let mut custom = HashSet::new();
    for (index, message) in request.messages.iter().enumerate().skip(start) {
        if let Some(items) = scope.restore(message) {
            let Some(outputs) =
                responses_patch::paired_outputs(&items, &request.messages[index + 1..])
            else {
                continue;
            };
            ordinary(&mut input, &request.messages[start..index], custom);
            input.extend(items);
            custom = outputs;
            start = index + 1;
        }
    }
    ordinary(&mut input, &request.messages[start..], custom);
    Ok(input_body(request, input, scope.patch_session.is_some()))
}

fn ordinary(input: &mut Vec<Value>, messages: &[Message], mut custom: HashSet<String>) {
    let mut wire = Vec::new();
    append_messages(&mut wire, messages, Some(super::ChatWire::Responses));
    for message in wire {
        if let Some(call_id) = message.tool_call_id {
            let output = match message.content {
                Some(WireContent::Text(text)) => Value::String(text),
                Some(WireContent::Parts(parts)) => {
                    Value::Array(parts.into_iter().map(part).collect())
                }
                _ => Value::String(String::new()),
            };
            let kind = if custom.remove(&call_id) {
                "custom_tool_call_output"
            } else {
                "function_call_output"
            };
            input.push(json!({"type":kind,"call_id":call_id,"output":output}));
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

fn input_body(request: &CompletionRequest, input: Vec<Value>, custom_patch: bool) -> Value {
    // Existing tools have optional parameters. Do not let the service infer
    // strict schemas and make every optional argument required.
    let tools: Vec<_> = request
        .tools
        .iter()
        .map(|tool| {
            if custom_patch && tool.name == responses_patch::NAME {
                return responses_patch::tool();
            }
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
        let wire = match effort {
            super::ReasoningEffort::Persistent => "disabled",
            level => level.as_str(),
        };
        body["reasoning"] = json!({"effort":wire,"summary":"auto"});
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
        WireContentPart::InputAudio { audio_url } => {
            json!({"type":"input_audio","audio_url":audio_url})
        }
        WireContentPart::File { file } => json!({
            "type":"input_file", "filename":file.filename, "file_data":file.file_data
        }),
    }
}

/// An error can echo all or part of an encrypted input. Keep only known,
/// safe diagnostics. A changed request is eligible for runner recovery only
/// on the server's exact JSON code, never on substrings of the message.
pub(super) fn private_error(
    private: PrivateHistory,
    status: u16,
    text: &str,
    repair_allowed: bool,
) -> &'static str {
    if matches!(status, 400 | 422) {
        if let Ok(body) = serde_json::from_str::<Value>(text) {
            match body["error"]["code"].as_str() {
                Some("invalid_encrypted_content")
                    if repair_allowed && private == PrivateHistory::Responses =>
                {
                    return "invalid_encrypted_content"
                }
                Some("invalid_encrypted_content") => {
                    return "Provider rejected the saved reasoning. No retry permitted."
                }
                _ => {}
            }
        }
    }
    // Preserve pre-stream recovery signals without disclosing any
    // provider-supplied text, even if a relay has no structured error code.
    if repair_allowed {
        if let Some(limit) = crate::response_error::input_limit(status, text) {
            return limit.diagnostic();
        }
    }
    if let Some(reason) = crate::response_error::rejection(status, text) {
        return reason;
    }
    if super::is_free_usage_limit(status, text) {
        return "FreeUsageLimitError";
    }
    match status {
        401 | 403 => "Authentication failed. Check the provider profile and API key.",
        429 if private == PrivateHistory::Media => "Provider rate limit reached.",
        429 if private == PrivateHistory::Google => "Google Chat rate limit reached.",
        429 if private == PrivateHistory::Mistral => "Mistral Chat rate limit reached.",
        429 if private == PrivateHistory::OpenRouter => "OpenRouter rate limit reached.",
        429 if private == PrivateHistory::DeepSeek => "DeepSeek Chat rate limit reached.",
        429 => "Responses rate limit reached.",
        _ if private == PrivateHistory::Media => {
            "Provider request failed. Error details omitted to protect attachments."
        }
        _ if private == PrivateHistory::Google => {
            "Google Chat request failed. Error details omitted to protect private history."
        }
        _ if private == PrivateHistory::Mistral => {
            "Mistral Chat request failed. Error details omitted to protect private history."
        }
        _ if private == PrivateHistory::OpenRouter => {
            "OpenRouter request failed. Error details omitted to protect private history."
        }
        _ if private == PrivateHistory::DeepSeek => {
            "DeepSeek Chat request failed. Error details omitted to protect private history."
        }
        _ => "Responses request failed. Error details omitted to protect private history.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_rejections_keep_only_actionable_limit_signals() {
        for private in [
            PrivateHistory::Responses,
            PrivateHistory::Patch,
            PrivateHistory::Google,
            PrivateHistory::Mistral,
            PrivateHistory::OpenRouter,
            PrivateHistory::DeepSeek,
        ] {
            for (status, code, message, expected) in [
                (
                    400,
                    "model_context_window_exceeded",
                    "shorten input",
                    "context_length_exceeded",
                ),
                (422, "1261", "Prompt too long", "context_length_exceeded"),
                (
                    413,
                    "context_length_exceeded",
                    "Request body too large",
                    "Request body too large",
                ),
                (400, "bad_input", "At most 5 PDFs", "Too many documents"),
            ] {
                let body =
                    json!({"error":{"code":code,"message":format!("{message} secret-echo")}})
                        .to_string();
                assert_eq!(private_error(private, status, &body, true), expected);
                let denied = private_error(private, status, &body, false);
                assert_ne!(denied, expected);
                assert!(!denied.contains("secret-echo"));
            }
            let echo = json!({"error":{"code":"bad_input"}, "input":"prompt too long secret-echo"})
                .to_string();
            let safe = private_error(private, 400, &echo, true);
            assert!(!safe.contains("secret-echo"));
            assert_ne!(safe, "context_length_exceeded");
        }
    }
}
