//! Stateless Responses input. Reuse the existing tool result grouping and
//! media validation. Local reasoning summaries aren't signed input items.

use super::{convert_messages, CompletionRequest, WireContent, WireContentPart};
use serde_json::{json, Value};

pub(super) fn encode(request: &CompletionRequest) -> Value {
    let mut input = Vec::new();
    // The first entry is always the top-level system prompt, sent as
    // instructions below. Preserve subsequent system messages in place.
    for message in convert_messages(request).into_iter().skip(1) {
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
