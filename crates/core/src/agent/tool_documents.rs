//! Associated PDF and recording bytes exist only for the duration of this turn. The saved
//! tool row contains a receipt, including when no provider can use the file.
use super::{dispatch::CallOutcome, AgentRunnerConfig, DocumentAttachment, RecordingAttachment};
use crate::document::{tool_pdf_size, MAX_TURN_TOOL_DOCUMENTS, MAX_TURN_TOOL_DOCUMENT_BYTES};
use crate::recording::{
    tool_recording_size, MAX_TURN_TOOL_RECORDINGS, MAX_TURN_TOOL_RECORDING_BYTES,
};
use crate::{CompletionRequest, Message, MessagePart, ModelSpec, PdfInput, Role};
use crate::{RecordingInput, ToolMediaSupport};
use uuid::Uuid;

const RESOURCE: &str = "read_mcp_resource";

enum Payload {
    Pdf(DocumentAttachment),
    Recording(RecordingAttachment),
}

struct LiveFile {
    session: Uuid,
    message: Uuid,
    index: usize,
    call: String,
    tool: String,
    file: Payload,
}

#[derive(Default)]
pub(super) struct ToolDocuments {
    live: Vec<LiveFile>,
    // Compaction or a provider limit cannot replenish a turn's allowance.
    count: usize,
    bytes: usize,
    clip_count: usize,
    clip_bytes: usize,
}

pub(super) fn strip_saved(history: &mut [Message]) {
    for row in history {
        for part in &mut row.parts {
            if let MessagePart::ToolResult {
                documents,
                recordings,
                ..
            } = part
            {
                documents.clear();
                recordings.clear();
            }
        }
    }
}

fn native(model: &ModelSpec) -> bool {
    model.supports_tools != Some(false)
        && model.input_media.as_ref().and_then(|m| m.pdf) == Some(PdfInput::Native)
}

pub(super) fn resource_call(tool: &dyn crate::Tool) -> bool {
    tool.name() == RESOURCE
        && tool.is_read_only()
        && tool.permission_action() == Some(crate::PermissionAction::Read)
}

pub(super) fn mcp_call(tool: &dyn crate::Tool) -> bool {
    tool.name() != RESOURCE
        && tool.permission_action() == Some(crate::PermissionAction::Mcp)
        && !tool.is_read_only()
        && crate::document::mcp_document_tool_name(tool.name())
}

pub(super) fn supported(config: &AgentRunnerConfig) -> bool {
    native(&config.model) && config.provider.supports_tool_documents(&config.model.id)
}

pub(super) fn support(config: &AgentRunnerConfig) -> ToolMediaSupport {
    let model = &config.model;
    if model.supports_tools == Some(false) {
        return ToolMediaSupport::default();
    }
    let recordings = model
        .input_media
        .as_ref()
        .and_then(|media| media.recordings)
        .zip(config.provider.tool_recording_input(&model.id))
        .map(|pair| match pair {
            (RecordingInput::AudioVideo, RecordingInput::AudioVideo) => RecordingInput::AudioVideo,
            _ => RecordingInput::Audio,
        });
    ToolMediaSupport {
        documents: supported(config),
        recordings,
    }
}

/// Dynamic schemas also apply when a command or child overrides the model.
pub(super) fn configure_read(
    config: &AgentRunnerConfig,
    definitions: &mut [crate::ToolDefinition],
) {
    let Some(read) = definitions.iter_mut().find(|def| def.name == "read") else {
        return;
    };
    let Some(fields) = read
        .parameters
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    if !fields.contains_key("native_pdf") {
        return;
    }
    if supported(config) {
        read.description.push_str(" For scans, diagrams or layout, use native_pdf=true with only path to send the entire PDF for this turn.");
    } else {
        fields.remove("native_pdf");
    }
}

impl ToolDocuments {
    pub(super) fn capture(
        &mut self,
        row: &Message,
        outcomes: &mut [CallOutcome],
        config: &AgentRunnerConfig,
    ) {
        for (index, result) in outcomes.iter_mut().enumerate() {
            if result.documents.is_empty() && result.recordings.is_empty() {
                continue;
            }
            let documents = std::mem::take(&mut result.documents);
            let recordings = std::mem::take(&mut result.recordings);
            if (result.name != "read"
                && !config.tools.iter().any(|tool| {
                    tool.name() == result.name
                        && (mcp_call(tool.as_ref()) || resource_call(tool.as_ref()))
                }))
                || result.is_error
                || result.cancelled
                || result.call_id.trim().is_empty()
            {
                continue;
            }
            if !recordings.is_empty() && result.name != "read" {
                if let Some(input) = support(config).recordings {
                    self.capture_recordings(row, index, result, recordings, input);
                }
            }
            if documents.is_empty() {
                continue;
            }
            if !supported(config) {
                result.output.push_str(
                    "\n[PDF omitted. This model route does not accept native tool PDFs.]",
                );
                continue;
            }
            if result.name == "read" && documents.len() != 1 {
                result
                    .output
                    .push_str("\n[PDF omitted. A file read must return exactly one PDF.]");
                continue;
            }
            let before = self.count;
            let offered = documents.len();
            for mut file in documents.into_iter().take(MAX_TURN_TOOL_DOCUMENTS) {
                if self.count == MAX_TURN_TOOL_DOCUMENTS {
                    break;
                }
                let Some(size) = tool_pdf_size(&file.media_type, &file.data) else {
                    continue;
                };
                if size > MAX_TURN_TOOL_DOCUMENT_BYTES - self.bytes {
                    continue;
                }
                file.name = Some("resource.pdf".into());
                self.live.push(LiveFile {
                    session: row.session_id,
                    message: row.id,
                    index,
                    call: result.call_id.clone(),
                    tool: result.name.clone(),
                    file: Payload::Pdf(file),
                });
                self.count += 1;
                self.bytes += size;
            }
            if self.count > before {
                result.output.push_str(
                    "\n[Live PDF available for this turn only. The file is not saved in chat.]",
                );
            }
            if self.count - before < offered {
                result.output.push_str(
                    "\n[One or more PDFs omitted for invalid content or the turn's file limits.]",
                );
            }
        }
    }

    fn capture_recordings(
        &mut self,
        row: &Message,
        index: usize,
        result: &mut CallOutcome,
        recordings: Vec<RecordingAttachment>,
        input: RecordingInput,
    ) {
        let before = self.clip_count;
        let offered = recordings.len();
        for mut clip in recordings.into_iter().take(MAX_TURN_TOOL_RECORDINGS) {
            if self.clip_count == MAX_TURN_TOOL_RECORDINGS {
                break;
            }
            let Some(size) = tool_recording_size(input, &clip.media_type, &clip.data) else {
                continue;
            };
            if size > MAX_TURN_TOOL_RECORDING_BYTES - self.clip_bytes {
                continue;
            }
            clip.name = None;
            self.live.push(LiveFile {
                session: row.session_id,
                message: row.id,
                index,
                call: result.call_id.clone(),
                tool: result.name.clone(),
                file: Payload::Recording(clip),
            });
            self.clip_count += 1;
            self.clip_bytes += size;
        }
        if self.clip_count > before {
            result.output.push_str(
                "\n[Live recording available for this turn only. The file is not saved in chat.]",
            );
        }
        if self.clip_count - before < offered {
            result.output.push_str(
                "\n[One or more recordings omitted for invalid content or the turn's file limits.]",
            );
        }
    }

    /// Project onto the exact tool row that survived context selection.
    /// Never reattach a file by call ID alone, including after compaction.
    pub(super) fn project(&mut self, request: &mut CompletionRequest, config: &AgentRunnerConfig) {
        if self.live.is_empty() {
            return;
        }
        if request.model_id != config.model.id {
            self.live.clear();
            return;
        }
        let media = support(config);
        self.live.retain(|entry| match &entry.file {
            Payload::Pdf(_) => media.documents,
            Payload::Recording(clip) => media
                .recordings
                .is_some_and(|input| input.permits(&clip.media_type)),
        });
        self.attach_visible(&mut request.messages);
    }

    fn attach_visible(&mut self, messages: &mut [Message]) {
        self.live.retain(|entry| {
            let Some(row) = messages.iter_mut().find(|row| {
                row.session_id == entry.session && row.id == entry.message && row.role == Role::Tool
            }) else {
                return false;
            };
            let Some(MessagePart::ToolResult {
                name,
                call_id,
                is_error: false,
                documents,
                recordings,
                ..
            }) = row.parts.get_mut(entry.index)
            else {
                return false;
            };
            if *name != entry.tool || *call_id != entry.call {
                return false;
            }
            match &entry.file {
                Payload::Pdf(file) => documents.push(file.clone()),
                Payload::Recording(clip) => recordings.push(clip.clone()),
            }
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_or_rewritten_tool_results_cannot_reacquire_a_live_file_by_call_id() {
        let row = Message::new(
            Uuid::new_v4(),
            Role::Tool,
            vec![MessagePart::tool_result(
                "shared", RESOURCE, "read", false, false,
            )],
            0,
        );
        for case in 0..6 {
            let mut window = ToolDocuments::default();
            window.live.push(LiveFile {
                session: row.session_id,
                message: row.id,
                index: 0,
                call: "shared".into(),
                tool: RESOURCE.into(),
                file: Payload::Pdf(DocumentAttachment {
                    media_type: "application/pdf".into(),
                    data: crate::encode_base64(b"%PDF-1.6\n%%EOF"),
                    name: None,
                }),
            });
            let mut changed = row.clone();
            match case {
                0 => changed.id = Uuid::new_v4(),
                1 => changed.session_id = Uuid::new_v4(),
                2 => changed.role = Role::Assistant,
                3 => changed.parts.insert(0, MessagePart::text("summary")),
                4 => {
                    changed.parts[0] =
                        MessagePart::tool_result("shared", RESOURCE, "rejected", true, false)
                }
                _ => changed.parts.clear(),
            }
            let mut current = [changed];
            window.attach_visible(&mut current);
            assert!(window.live.is_empty());
            let mut restored = [row.clone()];
            window.attach_visible(&mut restored);
            assert_eq!(restored[0], row);
        }
    }
}
