use super::*;
use opencode_core::document::{
    validate_document_payload, MAX_MESSAGE_ATTACHMENTS, MAX_MESSAGE_IMAGES,
    MAX_MESSAGE_IMAGE_BYTES, MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES, MAX_MESSAGE_TOTAL_IMAGE_BYTES,
};
use opencode_core::image::{decode_base64, image_mime_for_bytes, validate_tool_result_images};
use opencode_core::{ReasoningEffort, ToolResultImage};
use std::collections::BTreeMap;

impl Scope {
    pub(in crate::openai_compat) fn encode(
        &self,
        request: &CompletionRequest,
    ) -> Result<Value, ProviderError> {
        let mut steps = Vec::new();
        let mut pending = BTreeMap::new();
        for (index, message) in request.messages.iter().enumerate() {
            if message.role != Role::Tool && !pending.is_empty() {
                return Err(invalid());
            }
            match message.role {
                Role::User | Role::System => user(message, &mut steps)?,
                Role::Assistant => {
                    let projected = match self.restore(request.messages[..index].last(), message) {
                        Some(verified) => verified,
                        None => plain_assistant(message)?,
                    };
                    for step in projected {
                        if step["type"] == "function_call" {
                            let id = step["id"].as_str().ok_or_else(invalid)?;
                            let name = step["name"].as_str().ok_or_else(invalid)?;
                            if pending
                                .insert(id.to_owned(), (message.session_id, name.to_owned()))
                                .is_some()
                            {
                                return Err(invalid());
                            }
                        }
                        steps.push(step);
                    }
                }
                Role::Tool => {
                    for part in &message.parts {
                        if matches!(part, MessagePart::StepMeta { .. }) {
                            continue;
                        }
                        let MessagePart::ToolResult {
                            call_id,
                            name,
                            output,
                            is_error,
                            images,
                            documents,
                            recordings,
                            ..
                        } = part
                        else {
                            return Err(invalid());
                        };
                        // Tool IDs are local to the calling session. A match
                        // by ID and name alone cannot authorize foreign data.
                        let (owner, expected) = pending.remove(call_id).ok_or_else(invalid)?;
                        if owner != message.session_id || &expected != name {
                            return Err(invalid());
                        }
                        let mut step = json!({
                            "type":"function_result","call_id":call_id,"name":name,
                            "result":result(output,images,documents,recordings)?,
                        });
                        if *is_error {
                            step["is_error"] = Value::Bool(true);
                        }
                        steps.push(step);
                    }
                }
            }
        }
        if !pending.is_empty() || steps.is_empty() {
            return Err(invalid());
        }
        let mut generation = json!({"max_output_tokens":request.max_tokens});
        if let Some(temp) = request.temperature {
            generation["temperature"] = json!(temp);
        }
        if let Some(effort) = request.reasoning_effort {
            if effort == ReasoningEffort::Persistent {
                return Err(ProviderError::Unsupported {
                    message: "Persistent reasoning is unavailable on Google Interactions.".into(),
                });
            }
            generation["thinking_level"] = json!(self.capabilities.effort(effort).as_str());
            generation["thinking_summaries"] = json!("auto");
        }
        let mut body = json!({
            "model":request.model_id,"stream":true,"store":false,
            "generation_config":generation
        });
        body["input"] = Value::Array(steps);
        if !request.system_prompt.is_empty() {
            body["system_instruction"] = json!(request.system_prompt);
        }
        if !request.tools.is_empty() {
            body["tools"] = Value::Array(request.tools.iter().map(|tool|json!({
                "type":"function","name":tool.name,"description":tool.description,"parameters":tool.parameters,
            })).collect());
        }
        Ok(body)
    }
}

fn text_part(text: &str) -> Value {
    json!({"type":"text","text":text})
}

fn user(message: &Message, steps: &mut Vec<Value>) -> Result<(), ProviderError> {
    let mut content = Vec::new();
    let mut images = 0;
    let mut attachments = 0;
    let mut image_bytes = 0;
    let mut total = 0;
    for part in &message.parts {
        let block = match part {
            MessagePart::Text { text } | MessagePart::Compaction { summary: text, .. } => {
                if text.is_empty() {
                    continue;
                }
                if message.role == Role::System {
                    // Keep historical updates in order, separate from the active instruction.
                    text_part(&format!("<system-update>\n{text}\n</system-update>"))
                } else {
                    text_part(text)
                }
            }
            MessagePart::Recording {
                media_type, data, ..
            } if message.role == Role::User => {
                attachments += 1;
                // The direct route guard already validated and bounded the
                // canonical bytes. Count them with the image and PDF budget.
                total += super::super::recording::decoded_len(data);
                recording_part(media_type, data)?
            }
            MessagePart::Document {
                media_type, data, ..
            } if message.role == Role::User => {
                attachments += 1;
                total += validate_document_payload(media_type, data).map_err(|_| invalid())?;
                json!({"type":"document","mime_type":media_type,"data":data})
            }
            MessagePart::Image {
                media_type, data, ..
            } if message.role == Role::User => {
                if data.len() > MAX_MESSAGE_IMAGE_BYTES.div_ceil(3) * 4 {
                    return Err(invalid());
                }
                let bytes = decode_base64(data).map_err(|_| invalid())?;
                if bytes.len() > MAX_MESSAGE_IMAGE_BYTES
                    || image_mime_for_bytes(&bytes) != Some(media_type.as_str())
                    || !matches!(
                        media_type.as_str(),
                        "image/png" | "image/jpeg" | "image/webp"
                    )
                {
                    return Err(invalid());
                }
                attachments += 1;
                images += 1;
                total += bytes.len();
                image_bytes += bytes.len();
                json!({"type":"image","mime_type":media_type,"data":data})
            }
            MessagePart::StepMeta { .. } => continue,
            _ => return Err(invalid()),
        };
        if attachments > MAX_MESSAGE_ATTACHMENTS
            || images > MAX_MESSAGE_IMAGES
            || total > MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES
            || image_bytes > MAX_MESSAGE_TOTAL_IMAGE_BYTES
        {
            return Err(invalid());
        }
        content.push(block);
    }
    if !content.is_empty() {
        let mut step = json!({"type":"user_input"});
        step["content"] = Value::Array(content);
        steps.push(step);
    }
    Ok(())
}

/// History from a different provider or a locally edited turn has no
/// authority to supply Gemini signatures, reasoning or provider fields.
fn plain_assistant(message: &Message) -> Result<Vec<Value>, ProviderError> {
    let mut steps = Vec::new();
    for part in &message.parts {
        match part {
            MessagePart::Text { text } => {
                if !text.is_empty() {
                    steps.push(json!({"type":"model_output","content":[text_part(text)]}));
                }
            }
            MessagePart::ToolCall {
                call_id,
                name,
                arguments,
            } => {
                let args = if arguments.is_null() {
                    json!({})
                } else {
                    arguments.clone()
                };
                steps.push(
                    Call::new(call_id.clone(), name.clone(), args)
                        .ok_or_else(invalid)?
                        .step(),
                );
            }
            MessagePart::Reasoning { .. }
            | MessagePart::ProviderReplay(_)
            | MessagePart::StepMeta { .. } => {}
            _ => return Err(invalid()),
        }
    }
    Ok(steps)
}

fn recording_part(media_type: &str, data: &str) -> Result<Value, ProviderError> {
    let kind = opencode_core::recording::recording_kind(media_type).ok_or_else(invalid)?;
    let mime = match media_type {
        "audio/mp4" => "audio/m4a",
        "video/quicktime" => "video/mov",
        _ => media_type,
    };
    Ok(json!({"type":kind,"mime_type":mime,"data":data}))
}

fn result(
    text: &str,
    images: &[ToolResultImage],
    documents: &[opencode_core::agent::DocumentAttachment],
    recordings: &[opencode_core::agent::RecordingAttachment],
) -> Result<Value, ProviderError> {
    if images.is_empty() && documents.is_empty() && recordings.is_empty() {
        return Ok(Value::String(text.to_owned()));
    }
    validate_tool_result_images(images).map_err(|_| invalid())?;
    let mut content = Vec::new();
    if !text.is_empty() {
        content.push(text_part(text));
    }
    for image in images {
        content.push(json!({"type":"image","mime_type":image.media_type,"data":image.data}));
    }
    for file in documents {
        content.push(json!({"type":"document","mime_type":"application/pdf","data":file.data}));
    }
    for clip in recordings {
        content.push(recording_part(&clip.media_type, &clip.data)?);
    }
    Ok(Value::Array(content))
}
