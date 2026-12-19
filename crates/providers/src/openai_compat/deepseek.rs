//! DeepSeek Chat requires the original reasoning for every assistant turn
//! when tools are enabled. Only native scalar deltas may authorize replay.
//! <https://api-docs.deepseek.com/guides/thinking_mode/>

use super::{
    routes::{Binding, Transcript},
    CompletionRequest, Message, MessagePart, StreamChunk,
};
use serde_json::Value;

const PROVIDER: &str = "deepseek_chat";

pub(super) struct Scope {
    binding: Binding,
    tools: bool,
}

impl Scope {
    pub(super) fn new(provider: &str, endpoint: &str, model: &str, key: &str) -> Option<Self> {
        if provider != "deepseek"
            || !matches!(
                endpoint,
                "https://api.deepseek.com/v1/chat/completions"
                    | "https://api.deepseek.com/chat/completions"
            )
            || !matches!(
                model,
                "deepseek-v4-pro" | "deepseek-flash" | "deepseek-v4-flash"
            )
        {
            return None;
        }
        Some(Self {
            binding: Binding::new(
                "TruongCode DeepSeek reasoning key v1",
                provider,
                endpoint,
                model,
                key,
            ),
            tools: false,
        })
    }

    pub(super) fn bind(&mut self, request: &CompletionRequest) {
        self.tools = !request.tools.is_empty();
        self.binding.bind(request);
    }

    pub(super) fn restore(&self, previous: Option<&Message>, message: &Message) -> Option<String> {
        if !self.tools || message.role != super::Role::Assistant {
            return None;
        }
        // Like OpenCode's requireReasoning path, use an empty field on
        // ordinary history. Never borrow a foreign model's visible trace.
        let Some((parts, _)) =
            previous.and_then(|row| self.binding.restore(PROVIDER, row, message))
        else {
            return Some(String::new());
        };
        Some(
            parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Reasoning {
                        text,
                        signature: None,
                    } => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
        )
    }
}

pub(super) struct Capture {
    transcript: Transcript,
    has_reasoning: bool,
}

impl Capture {
    pub(super) fn new(scope: Scope) -> Option<Self> {
        Some(Self {
            transcript: Transcript::new(scope.binding)?,
            has_reasoning: false,
        })
    }

    pub(super) fn accepts(delta: &serde_json::Map<String, Value>, visible: Option<&str>) -> bool {
        let native = delta
            .get("reasoning_content")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        native == visible
    }

    pub(super) fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        self.has_reasoning |= matches!(chunk, StreamChunk::ReasoningDelta(_));
        self.transcript.observe(chunk)
    }

    pub(super) fn finish(self) -> Option<StreamChunk> {
        if !self.has_reasoning {
            return None;
        }
        // No second copy of the trace. The tag authenticates the original
        // canonical parts, including interleaved calls and text.
        self.transcript.finish(PROVIDER, Vec::<Value>::new())
    }
}
