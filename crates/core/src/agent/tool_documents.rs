//! Associated PDF bytes exist only for the duration of this turn. The saved
//! tool row contains a receipt, including when no provider can use the file.
use super::{dispatch::CallOutcome, AgentRunnerConfig, DocumentAttachment};
use crate::document::{tool_pdf_size, MAX_TURN_TOOL_DOCUMENTS, MAX_TURN_TOOL_DOCUMENT_BYTES};
use crate::{CompletionRequest, Message, MessagePart, ModelSpec, PdfInput, Role};
use uuid::Uuid;

const RESOURCE: &str = "read_mcp_resource";

struct LivePdf {
    session: Uuid,
    message: Uuid,
    index: usize,
    call: String,
    file: DocumentAttachment,
}

#[derive(Default)]
pub(super) struct ToolDocuments {
    live: Vec<LivePdf>,
    // Compaction or a provider limit cannot replenish a turn's allowance.
    count: usize,
    bytes: usize,
}

pub(super) fn strip_saved(history: &mut [Message]) {
    for row in history {
        for part in &mut row.parts {
            if let MessagePart::ToolResult { documents, .. } = part {
                documents.clear();
            }
        }
    }
}

fn native(model: &ModelSpec) -> bool {
    model.supports_tools != Some(false)
        && model.input_media.as_ref().and_then(|m| m.pdf) == Some(PdfInput::Native)
}

impl ToolDocuments {
    pub(super) fn capture(
        &mut self,
        row: &Message,
        outcomes: &mut [CallOutcome],
        config: &AgentRunnerConfig,
    ) {
        for (index, result) in outcomes.iter_mut().enumerate() {
            if result.documents.is_empty() {
                continue;
            }
            let documents = std::mem::take(&mut result.documents);
            if result.name != RESOURCE
                || result.is_error
                || result.cancelled
                || result.call_id.is_empty()
            {
                continue;
            }
            if !native(&config.model) || !config.provider.supports_tool_documents(&config.model.id)
            {
                result.output.push_str(
                    "\n[PDF omitted. This model route does not accept native tool PDFs.]",
                );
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
                self.live.push(LivePdf {
                    session: row.session_id,
                    message: row.id,
                    index,
                    call: result.call_id.clone(),
                    file,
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

    /// Project onto the exact tool row that survived context selection.
    /// Never reattach a file by call ID alone, including after compaction.
    pub(super) fn project(&mut self, request: &mut CompletionRequest, config: &AgentRunnerConfig) {
        if self.live.is_empty() {
            return;
        }
        if request.model_id != config.model.id
            || !native(&config.model)
            || !config.provider.supports_tool_documents(&request.model_id)
        {
            self.live.clear();
            return;
        }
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
                ..
            }) = row.parts.get_mut(entry.index)
            else {
                return false;
            };
            if name != RESOURCE || *call_id != entry.call {
                return false;
            }
            documents.push(entry.file.clone());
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
            window.live.push(LivePdf {
                session: row.session_id,
                message: row.id,
                index: 0,
                call: "shared".into(),
                file: DocumentAttachment {
                    media_type: "application/pdf".into(),
                    data: crate::encode_base64(b"%PDF-1.6\n%%EOF"),
                    name: None,
                },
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
