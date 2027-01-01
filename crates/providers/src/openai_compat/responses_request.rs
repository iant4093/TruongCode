//! Stateless Responses input. Reuse the existing tool result grouping and
//! media validation while preserving the native order of authenticated items.

use super::{
    append_messages, responses_patch, CompletionRequest, Message, PrivateHistory, Scope,
    WireContent, WireContentPart,
};
use serde_json::{json, Value};
use std::collections::HashSet;

/// This exact diagnostic is a control signal to the runner. Only a
/// pre-stream rejection of an encrypted item on the wire can produce it.
pub(super) const REPLAY_REJECTION: &str = "invalid_encrypted_content";

/// Unlike ordinary backoff, the runner's repair would be immediate. Don't
/// let a lower-priority delay or an unreadable hint get lost in the handoff.
pub(super) fn replay_headers_allow_retry(headers: &reqwest::header::HeaderMap) -> bool {
    ["retry-after", "retry-after-ms"].iter().all(|name| {
        headers.get_all(*name).iter().all(|value| {
            value
                .to_str()
                .is_ok_and(|s| s.trim().parse::<f64>() == Ok(0.0))
        })
    }) && headers.get_all("x-should-retry").iter().all(|value| {
        value
            .to_str()
            .is_ok_and(|s| s.trim().eq_ignore_ascii_case("true"))
    })
}

/// Confirm the rejection shape without accepting a partial result, a
/// usage/billing envelope, or duplicate keys hidden by a JSON map.
fn replay_rejection(text: &str) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rejection {
        error: Detail,
        #[serde(rename = "type")]
        kind: Option<String>,
        #[serde(rename = "request_id")]
        _request_id: Option<String>,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Detail {
        code: String,
        #[serde(rename = "type")]
        kind: Option<String>,
        #[serde(rename = "message")]
        _message: Option<String>,
        #[serde(rename = "param")]
        _param: Option<String>,
    }
    serde_json::from_str::<Rejection>(text).is_ok_and(|body| {
        body.error.code == REPLAY_REJECTION
            && matches!(body.kind.as_deref(), None | Some("error"))
            && matches!(
                body.error.kind.as_deref(),
                None | Some("invalid_request_error")
            )
    })
}

pub(super) fn encode(
    request: &CompletionRequest,
    scope: &Scope,
) -> Result<Value, super::ProviderError> {
    let (mut input, mut start) = super::native_compaction::restore_input(&request.messages, scope)?;
    let mut custom = HashSet::new();
    for (index, message) in request.messages.iter().enumerate().skip(start) {
        if let Some(items) = scope.restore(request.messages[..index].last(), message) {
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
                Some(REPLAY_REJECTION)
                    if repair_allowed
                        && private == PrivateHistory::Responses
                        && replay_rejection(text) =>
                {
                    return REPLAY_REJECTION
                }
                Some(REPLAY_REJECTION) => {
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
        429 if matches!(
            private,
            PrivateHistory::Structured | PrivateHistory::Routing
        ) =>
        {
            "Provider rate limit reached."
        }
        429 => "Responses rate limit reached.",
        _ if private == PrivateHistory::Routing => {
            "OpenAI request failed. Error details omitted to protect routing data."
        }
        _ if private == PrivateHistory::Structured => {
            "Provider rejected the structured request. Check model support and the schema."
        }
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
    fn replay_rejection_requires_one_known_unbilled_error() {
        let error = json!({"code":REPLAY_REJECTION,"type":"invalid_request_error",
            "param":null,"message":"private-echo"});
        let body = json!({"type":"error","error":error,"request_id":"request_1"});
        assert_eq!(
            private_error(PrivateHistory::Responses, 422, &body.to_string(), true),
            REPLAY_REJECTION,
        );
        for extra in [
            "cost",
            "output_text",
            "usage",
            "response",
            "metadata",
            "billing",
        ] {
            for nested in [false, true] {
                let mut ambiguous = body.clone();
                let target = if nested {
                    &mut ambiguous["error"]
                } else {
                    &mut ambiguous
                };
                target[extra] = json!({"details":"private-echo"});
                let safe =
                    private_error(PrivateHistory::Responses, 400, &ambiguous.to_string(), true);
                assert_ne!(safe, REPLAY_REJECTION);
                assert!(!safe.contains("private-echo"));
            }
        }
        for ambiguous in [
            format!(r#"{{"error":{{"code":"bad_field"}},"error":{error}}}"#),
            format!(r#"{{"error":{{"code":"bad_field","code":"{REPLAY_REJECTION}"}}}}"#),
            json!({"type":"response.completed","error":error}).to_string(),
            json!({"error":{"type":"billing_error","code":REPLAY_REJECTION}}).to_string(),
            json!({"error":{"message":{"usage":{}}, "code":REPLAY_REJECTION}}).to_string(),
        ] {
            assert_ne!(
                private_error(PrivateHistory::Responses, 400, &ambiguous, true),
                REPLAY_REJECTION
            );
        }
    }

    #[test]
    fn replay_repair_needs_clear_consistent_immediate_headers() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-should-retry", "True".parse().unwrap());
        headers.insert("retry-after-ms", "0".parse().unwrap());
        assert!(replay_headers_allow_retry(&headers));
        for (name, hint) in [
            ("retry-after", "1"),
            ("retry-after-ms", "0.1"),
            ("retry-after", "invalid"),
            ("x-should-retry", "false"),
            ("x-should-retry", "unknown"),
        ] {
            let mut conflicting = headers.clone();
            conflicting.append(name, hint.parse().unwrap());
            assert!(!replay_headers_allow_retry(&conflicting));
        }
    }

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
