//! Mistral's native Chat format embeds thinking in assistant content.
//! Preserve its position and signature without promoting arbitrary provider
//! objects to subsequent requests. Only the exact issuing model can replay.

use super::{
    content,
    routes::{Binding, Transcript, MAX_BYTES},
    CompletionRequest, Message, MessagePart, ProviderError, ReasoningEffort, StreamChunk,
    WireContent,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const ENDPOINT: &str = "https://api.mistral.ai/v1/chat/completions";
const PROVIDER: &str = "mistral_chat";
const MAX_UNITS: usize = 65_536;

enum Model {
    Large,
    Small,
    Magistral,
}

pub(super) struct Scope {
    model: Model,
    binding: Binding,
}

impl Scope {
    pub(super) fn new(
        provider: &str,
        endpoint: &str,
        model: &str,
        credential: &str,
    ) -> Option<Self> {
        if provider != "mistral" || endpoint != ENDPOINT {
            return None;
        }
        let model_kind = match model {
            "mistral-large-4" | "mistral-large-4-0" => Model::Large,
            "mistral-small-2603" => Model::Small,
            "magistral-medium-latest" => Model::Magistral,
            _ => return None,
        };
        Some(Self {
            model: model_kind,
            binding: Binding::new(
                "TruongCode Mistral Chat thinking key v1",
                provider,
                endpoint,
                model,
                credential,
            ),
        })
    }

    pub(super) fn bind(&mut self, request: &CompletionRequest) {
        self.binding.bind(request);
    }

    // https://docs.mistral.ai/inference/conversations/reasoning
    // https://docs.mistral.ai/resources/deprecated/native-reasoning
    pub(super) fn options(
        &self,
        effort: Option<ReasoningEffort>,
        body: &mut Value,
    ) -> Result<(), ProviderError> {
        let Some(object) = body.as_object_mut() else {
            return Err(ProviderError::Other("Invalid Chat request".into()));
        };
        // Mistral includes usage in its stream without this OpenAI option.
        object.remove("stream_options");
        use ReasoningEffort::{High, Low, Medium};
        match (&self.model, effort) {
            (_, None) | (Model::Large, Some(Low | Medium | High)) | (Model::Small, Some(High)) => {}
            (Model::Magistral, Some(High)) => {
                object.remove("reasoning_effort");
                object.insert("prompt_mode".into(), "reasoning".into());
            }
            (_, Some(value)) => {
                return Err(ProviderError::Unsupported {
                    message: format!(
                        "Mistral model does not support {} reasoning effort",
                        value.as_str()
                    ),
                });
            }
        }
        Ok(())
    }

    pub(super) fn restore(&self, previous: &Message, message: &Message) -> Option<WireContent> {
        let (visible, raw) = self.binding.restore(PROVIDER, previous, message)?;
        if raw.is_empty() {
            return None;
        }
        let mut bytes = MAX_BYTES;
        let mut units = MAX_UNITS;
        for block in raw {
            bytes = bytes.checked_sub(block["signature"].as_str().map_or(0, str::len))?;
            units = units.checked_sub(block["units"].as_array()?.len())?;
        }
        let mut blocks = raw.iter();
        let mut parts = visible.iter().peekable();
        let mut content = Vec::new();
        while let Some(part) = parts.next() {
            match part {
                MessagePart::Text { text } => content.push(json!({"type":"text","text":text})),
                MessagePart::ToolCall { .. } => {}
                _ if content::is_origin(part) => {
                    let text =
                        match parts.next_if(|part| matches!(part, MessagePart::Reasoning { .. })) {
                            Some(MessagePart::Reasoning {
                                text,
                                signature: None,
                            }) => text.as_str(),
                            _ => "",
                        };
                    content.push(Block::deserialize(blocks.next()?).ok()?.rebuild(text)?);
                }
                _ => return None,
            }
        }
        blocks
            .next()
            .is_none()
            .then_some(WireContent::Mistral(content))
    }
}

/// Keep only private metadata and byte boundaries. The actual text always
/// comes from the canonical assistant parts after authentication.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    units: Vec<usize>,
    signature: Option<String>,
    closed: Option<bool>,
}

impl Block {
    fn rebuild(self, mut text: &str) -> Option<Value> {
        let mut thinking = Vec::new();
        for len in self.units {
            let (unit, rest) = text.split_at_checked(len)?;
            thinking.push(json!({"type":"text","text":unit}));
            text = rest;
        }
        if !text.is_empty() {
            return None;
        }
        let mut block = json!({"type":"thinking","thinking":thinking});
        if let Some(signature) = self.signature {
            block["signature"] = signature.into();
        }
        if let Some(closed) = self.closed {
            block["closed"] = closed.into();
        }
        Some(block)
    }
}

pub(super) struct Capture {
    transcript: Transcript,
    blocks: Vec<Block>,
    units: usize,
}

impl Capture {
    pub(super) fn new(scope: Scope) -> Option<Self> {
        Some(Self {
            transcript: Transcript::new(scope.binding)?,
            blocks: Vec::new(),
            units: MAX_UNITS,
        })
    }

    /// `closed: true` is common on every streaming fragment. A different
    /// signature following a signed unit starts a separate thinking block.
    pub(super) fn starts_new_block(&self, part: &Value) -> bool {
        self.blocks
            .last()
            .and_then(|block| block.signature.as_deref())
            .zip(part["signature"].as_str())
            .is_some_and(|(previous, next)| previous != next)
    }

    pub(super) fn thinking(&mut self, part: &Value, units: &[&str]) -> Option<()> {
        if part["type"] != "thinking" {
            return None;
        }
        // An unsupported unit (e.g. a tool reference) must not be replayed
        // as if our text-only reconstruction were the original signed block.
        match &part["thinking"] {
            Value::String(_) => {}
            Value::Array(items) if items.len() == units.len() => {}
            _ => return None,
        }
        self.units = self.units.checked_sub(units.len())?;
        let block = self.blocks.last_mut()?;
        block.units.extend(units.iter().map(|unit| unit.len()));
        if !part["signature"].is_null() {
            let signature = part["signature"].as_str()?;
            if block
                .signature
                .as_deref()
                .is_some_and(|old| old != signature)
            {
                return None;
            }
            if block.signature.is_none() {
                self.transcript.bytes = self.transcript.bytes.checked_sub(signature.len())?;
                block.signature = Some(signature.into());
            }
        }
        if !part["closed"].is_null() {
            block.closed = Some(part["closed"].as_bool()?);
        }
        Some(())
    }

    pub(super) fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        if matches!(chunk, StreamChunk::ProviderReplay(_)) {
            self.blocks.push(Block::default());
        }
        self.transcript.observe(chunk)
    }

    pub(super) fn finish(self) -> Option<StreamChunk> {
        if self.blocks.is_empty() {
            return None;
        }
        self.transcript.finish(PROVIDER, self.blocks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openai_compat::{
        OpenAiCompatConfig, OpenAiCompatProvider, PrivateHistory, Protocol, ResponseState,
    };
    use opencode_core::Role;
    use uuid::Uuid;

    const KEY: &str = "synthetic-credential";
    const MODEL: &str = "mistral-large-4";
    const PROOF: &str = " PRIVATE-signature== ";
    const THOUGHT: &str = "Café🔎";

    fn client(provider: &str, url: &str, key: &str) -> OpenAiCompatProvider {
        OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: url.into(),
            api_key: key.into(),
        })
        .with_provider_id(provider)
    }

    fn direct() -> OpenAiCompatProvider {
        client("mistral", "https://api.mistral.ai/v1/", KEY)
    }

    fn message(role: Role, parts: Vec<MessagePart>) -> Message {
        Message {
            id: Uuid::from_u128(if role == Role::Assistant { 2 } else { 1 }),
            session_id: Uuid::from_u128(100),
            role,
            parts,
            created_at: 1,
        }
    }

    fn request() -> CompletionRequest {
        CompletionRequest {
            model_id: MODEL.into(),
            system_prompt: "Test".into(),
            messages: vec![message(Role::User, vec![MessagePart::text("Check")])],
            tools: vec![],
            max_tokens: 512,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: vec![],
        }
    }

    fn state_for(client: &OpenAiCompatProvider, req: &CompletionRequest) -> ResponseState {
        let (_, protocol, _) = client.prepare(req, false).unwrap();
        let mut state = ResponseState::new(Box::pin(futures::stream::empty()), KEY.into());
        state.set_protocol(protocol);
        state
    }

    #[test]
    fn native_options_reject_unsupported_explicit_effort_and_preserve_default() {
        use ReasoningEffort::*;
        let mut req = request();
        for model in [MODEL, "mistral-small-2603", "magistral-medium-latest"] {
            req.model_id = model.into();
            for effort in [
                None,
                Some(Minimal),
                Some(Low),
                Some(Medium),
                Some(High),
                Some(XHigh),
                Some(Max),
            ] {
                req.reasoning_effort = effort;
                let result = direct().prepare(&req, false);
                let supported = matches!(effort, None | Some(High))
                    || (model == MODEL && matches!(effort, Some(Low | Medium)));
                if !supported {
                    assert!(matches!(result, Err(ProviderError::Unsupported { .. })));
                    continue;
                }
                let (endpoint, _, body) = result.unwrap();
                assert_eq!(endpoint, ENDPOINT);
                assert_eq!(body["stream"], true);
                assert!(body.get("stream_options").is_none());
                if effort.is_some() && model == "magistral-medium-latest" {
                    assert_eq!(body["prompt_mode"], "reasoning");
                    assert!(body.get("reasoning_effort").is_none());
                } else {
                    assert!(body.get("prompt_mode").is_none());
                    assert_eq!(
                        body.get("reasoning_effort").and_then(Value::as_str),
                        effort.map(ReasoningEffort::as_str)
                    );
                    if effort.is_none() {
                        assert!(body.get("reasoning_effort").is_none());
                    }
                }
            }
        }
        req.reasoning_effort = Some(Max);
        for (provider, url, model) in [
            ("proxy", ENDPOINT, MODEL),
            ("mistral", "https://other.invalid/v1", MODEL),
            ("mistral", "https://api.mistral.ai/v1/custom", MODEL),
            ("mistral", ENDPOINT, "gateway/mistral-large-4"),
            ("mistral", ENDPOINT, "mistral-medium-2604"),
            ("mistral", ENDPOINT, "deepseek-v4-1-flash-1017"),
            ("mistral", ENDPOINT, "zai-glm-5-4"),
        ] {
            req.model_id = model.into();
            let (_, protocol, body) = client(provider, url, KEY).prepare(&req, false).unwrap();
            assert!(matches!(protocol, Protocol::Chat));
            assert_eq!(body["reasoning_effort"], "max");
            assert_eq!(body["stream_options"]["include_usage"], true);
        }
    }

    fn captured() -> CompletionRequest {
        let mut req = request();
        let mut state = state_for(&direct(), &req);
        state.handle_delta(
            json!({"content":[
                {"type":"text","text":"Start."},
                {"type":"thinking","thinking":[{"type":"text","text":"Caf"}],"closed":true}
            ]})
            .as_object()
            .unwrap(),
        );
        state.handle_delta(json!({"content":[
            {"type":"thinking","thinking":[{"type":"text","text":"é"},{"type":"text","text":"🔎"}],"signature":PROOF,"closed":true},
            {"type":"text","text":"Done."},
            {"type":"thinking","thinking":[],"signature":"PRIVATE-empty","closed":true}
        ],"reasoning":"duplicate","tool_calls":[{"index":0,"function":{"arguments":"{"}}]}).as_object().unwrap());
        state.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"ab1234567","function":{"name":"read","arguments":"\"path\":\"x\"}"}}
        ]},"finish_reason":"tool_calls"}],"usage":{"completion_tokens":12}}));
        state.finalize_on_eof();
        let chunks: Vec<_> = state.queue.into_iter().collect::<Result<_, _>>().unwrap();
        assert!(!format!("{chunks:?}").contains("PRIVATE"));
        assert_eq!(chunks.len(), 13);
        assert_eq!(chunks[0], StreamChunk::TextDelta("Start.".into()));
        assert_eq!(chunks[1], content::origin());
        assert_eq!(chunks[2], StreamChunk::ReasoningDelta("Caf".into()));
        assert_eq!(chunks[3], StreamChunk::ReasoningDelta("é".into()));
        assert_eq!(chunks[4], StreamChunk::ReasoningDelta("🔎".into()));
        assert_eq!(chunks[5], StreamChunk::TextDelta("Done.".into()));
        assert_eq!(chunks[6], content::origin());
        let StreamChunk::ToolCallStart { call_id, name } = &chunks[7] else {
            panic!()
        };
        let mut raw = String::new();
        for chunk in &chunks[8..10] {
            let StreamChunk::ToolCallArgsDelta { call_id: id, delta } = chunk else {
                panic!()
            };
            assert_eq!(id, call_id);
            raw.push_str(delta);
        }
        let StreamChunk::ProviderReplay(record) = &chunks[10] else {
            panic!()
        };
        assert!(matches!(&chunks[11], StreamChunk::Usage(usage) if usage.output_tokens == 12));
        assert!(
            matches!(&chunks[12], StreamChunk::Done { stop_reason } if stop_reason=="tool_calls")
        );
        assert_eq!(record.provider, PROVIDER);
        for value in [THOUGHT, KEY, call_id, "Start.", "Done."] {
            assert!(!record.data.to_string().contains(value));
        }
        let origin = |index: usize| {
            let StreamChunk::ProviderReplay(meta) = &chunks[index] else {
                panic!()
            };
            MessagePart::ProviderReplay(meta.clone())
        };
        let msg = message(
            Role::Assistant,
            vec![
                MessagePart::text("Start."),
                origin(1),
                MessagePart::reasoning(THOUGHT, None),
                MessagePart::text("Done."),
                origin(6),
                MessagePart::tool_call(call_id, name, serde_json::from_str(&raw).unwrap()),
                MessagePart::ProviderReplay(record.clone()),
                MessagePart::step_meta(MODEL, 8, 12, 0, 0, 0.0),
            ],
        );
        assert!(
            !serde_json::to_string(&msg.public_parts().collect::<Vec<_>>())
                .unwrap()
                .contains("PRIVATE")
        );
        req.messages
            .push(serde_json::from_value(serde_json::to_value(msg).unwrap()).unwrap());
        req
    }

    #[test]
    fn native_thinking_replays_signed_and_empty_blocks_without_reordering_calls() {
        let req = captured();
        let (_, protocol, body) = direct().prepare(&req, false).unwrap();
        assert!(matches!(
            protocol.private_history(&body),
            Some(PrivateHistory::Mistral)
        ));
        let assistant = &body["messages"][2];
        assert_eq!(
            assistant["content"],
            json!([
                {"type":"text","text":"Start."},
                {"type":"thinking","thinking":[
                    {"type":"text","text":"Caf"},
                    {"type":"text","text":"é"},
                    {"type":"text","text":"🔎"}
                ],"closed":true,"signature":PROOF},
                {"type":"text","text":"Done."},
                {"type":"thinking","thinking":[],"closed":true,"signature":"PRIVATE-empty"}
            ])
        );
        assert_eq!(assistant["tool_calls"][0]["id"], "ab1234567");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"x\"}"
        );
        assert!(assistant.get("reasoning_content").is_none());
    }

    #[test]
    fn adjacent_signed_blocks_keep_empty_units_and_independent_signatures() {
        let mut req = request();
        let mut state = state_for(&direct(), &req);
        let content = json!([
            {"type":"thinking","thinking":[{"type":"text","text":""}],"signature":"a"},
            {"type":"thinking","thinking":[{"type":"text","text":"Trace"}],"signature":"b"},
            {"type":"text","text":"Answer."}
        ]);
        state.handle_json(
            &json!({"choices":[{"delta":{"content":content},"finish_reason":"stop"}]}),
        );
        state.finalize_on_eof();
        let mut parts = Vec::new();
        for item in state.queue {
            match item.unwrap() {
                StreamChunk::ProviderReplay(record) => {
                    parts.push(MessagePart::ProviderReplay(record))
                }
                StreamChunk::ReasoningDelta(text) => {
                    assert_eq!(text, "Trace");
                    parts.push(MessagePart::reasoning(text, None));
                }
                StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
                StreamChunk::Done { .. } => {}
                _ => panic!("unexpected stream chunk"),
            }
        }
        req.messages.push(message(Role::Assistant, parts));
        let (_, _, body) = direct().prepare(&req, false).unwrap();
        assert_eq!(body["messages"][2]["content"], content);
    }

    #[test]
    fn thinking_never_crosses_route_credentials_or_modified_history() {
        let req = captured();
        let check = |client: OpenAiCompatProvider, req: &CompletionRequest| {
            let (_, protocol, body) = client.prepare(req, false).unwrap();
            assert!(protocol.private_history(&body).is_none());
            let raw = body.to_string();
            for private in [
                THOUGHT,
                "PRIVATE",
                "reasoning_content",
                PROVIDER,
                "chat_content",
            ] {
                assert!(!raw.contains(private));
            }
            assert!(raw.contains("Done.") && raw.contains("ab1234567"));
        };
        for client in [
            client("other", ENDPOINT, KEY),
            client("mistral", "https://api.mistral.ai.invalid/v1", KEY),
            client("mistral", "https://api.mistral.ai/v1/responses", KEY),
            client("mistral", ENDPOINT, ""),
            client("mistral", ENDPOINT, "changed"),
        ] {
            check(client, &req);
        }
        for case in 0..9 {
            let mut req = req.clone();
            match case {
                0 => req.model_id = "mistral-small-2603".into(),
                1 => req.messages[0].parts[0] = MessagePart::text("new context"),
                2 => req.messages[1].session_id = Uuid::from_u128(99),
                3 => req.messages[1].parts[0] = MessagePart::text("Different"),
                4 => req.messages[1].parts[2] = MessagePart::reasoning("Edited", None),
                5 => {
                    req.messages[1].parts[5] =
                        MessagePart::tool_call("ab1234567", "edit", json!({}))
                }
                6 => {
                    let MessagePart::ProviderReplay(record) = &mut req.messages[1].parts[6] else {
                        panic!()
                    };
                    record.data["blocks"][0]["signature"] = "PRIVATE-edited".into();
                }
                7 => {
                    req.messages[1].parts.remove(6);
                }
                8 => req.messages[1].parts.swap(0, 1),
                _ => unreachable!(),
            }
            check(direct(), &req);
        }
    }

    #[test]
    fn interruptions_keep_partial_reasoning_private_without_authenticating_replay() {
        for finish in [
            None,
            Some("length"),
            Some("sensitive"),
            Some("network_error"),
            Some("refusal"),
        ] {
            let mut req = request();
            let mut state = state_for(&direct(), &req);
            state.handle_json(&json!({"choices":[{"delta":{"content":[
                {"type":"thinking","thinking":THOUGHT,"signature":PROOF},
                {"type":"text","text":"Visible."}
            ]},"finish_reason":finish}]}));
            state.handle_event("", "[DONE]");
            let items = state.queue.into_iter().collect::<Vec<_>>();
            assert!(!format!("{items:?}").contains("PRIVATE"));
            let [Ok(StreamChunk::ProviderReplay(marker)), Ok(StreamChunk::ReasoningDelta(reason)), Ok(StreamChunk::TextDelta(text)), terminal] =
                items.as_slice()
            else {
                panic!("unexpected stream")
            };
            assert!(matches!(
                (finish, terminal),
                (
                    None | Some("network_error"),
                    Err(ProviderError::Stream { .. })
                ) | (
                    Some("length" | "sensitive" | "refusal"),
                    Ok(StreamChunk::Done { .. })
                )
            ));
            req.messages.push(message(
                Role::Assistant,
                vec![
                    MessagePart::ProviderReplay(marker.clone()),
                    MessagePart::reasoning(reason, None),
                    MessagePart::text(text),
                ],
            ));
            let (_, _, body) = client("other", ENDPOINT, KEY).prepare(&req, false).unwrap();
            assert_eq!(
                body["messages"][2],
                json!({"role":"assistant","content":"Visible."})
            );
        }
    }

    #[test]
    fn unrepresentable_or_over_budget_thinking_cannot_lose_the_answer_or_replay_partial_metadata() {
        for oversized in [false, true] {
            let req = request();
            let mut state = state_for(&direct(), &req);
            let mut units = vec![json!({"type":"text","text":"Visible reasoning"})];
            if oversized {
                let Some(crate::openai_compat::ChatCapture::Mistral(capture)) = &mut state.capture
                else {
                    panic!()
                };
                capture.transcript.bytes = 1;
            } else {
                units.push(json!({"type":"encrypted","text":"PRIVATE-inner"}));
            }
            state.handle_json(&json!({"choices":[{"delta":{"content":[
                {"type":"thinking","thinking":units,"signature":PROOF},
                {"type":"text","text":"Visible answer."}
            ]},"finish_reason":"stop"}]}));
            state.finalize_on_eof();
            let chunks: Vec<_> = state.queue.into_iter().collect::<Result<_, _>>().unwrap();
            assert_eq!(
                chunks,
                vec![
                    content::origin(),
                    StreamChunk::ReasoningDelta("Visible reasoning".into()),
                    StreamChunk::TextDelta("Visible answer.".into()),
                    StreamChunk::Done {
                        stop_reason: "stop".into()
                    },
                ]
            );
        }
    }

    #[test]
    fn error_frames_do_not_echo_thinking_or_mask_usage() {
        for event in ["error", ""] {
            let mut state = state_for(&direct(), &request());
            let error = json!({"error":{"message":PROOF},"usage":{"completion_tokens":9}});
            state.handle_event(event, &error.to_string());
            assert!(
                matches!(state.queue.pop_front(), Some(Ok(StreamChunk::Usage(usage))) if usage.output_tokens == 9)
            );
            assert!(
                matches!(state.queue.pop_front(), Some(Err(ProviderError::Stream { message })) if !message.contains("PRIVATE"))
            );
            assert!(state.queue.is_empty() && state.terminal);
        }
    }

    #[test]
    fn typed_content_origin_does_not_invalidate_google_tool_signatures() {
        let client = client(
            "google",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            KEY,
        );
        let mut req = request();
        req.model_id = "gemini-4-neon".into();
        let mut state = state_for(&client, &req);
        state.handle_json(&json!({"choices":[{"delta":{
            "content":[{"type":"thinking","thinking":"check"},{"type":"text","text":"Plan."}],
            "tool_calls":[{
                "index":0,"id":"abc","function":{"name":"read","arguments":"{}"},
                "extra_content":{"google":{"thought_signature":PROOF}}
            }]
        },"finish_reason":"tool_calls"}]}));
        state.finalize_on_eof();
        let records: Vec<_> = state
            .queue
            .into_iter()
            .filter_map(|item| match item.unwrap() {
                StreamChunk::ProviderReplay(record) => Some(MessagePart::ProviderReplay(record)),
                _ => None,
            })
            .collect();
        assert_eq!(records.len(), 2);
        req.messages.push(message(
            Role::Assistant,
            vec![
                records[0].clone(),
                MessagePart::reasoning("check", None),
                MessagePart::text("Plan."),
                MessagePart::tool_call("abc", "read", json!({})),
                records[1].clone(),
            ],
        ));
        let (_, protocol, body) = client.prepare(&req, false).unwrap();
        assert!(matches!(
            protocol.private_history(&body),
            Some(PrivateHistory::Google)
        ));
        let assistant = &body["messages"][2];
        assert_eq!(assistant["content"], "Plan.");
        assert_eq!(
            assistant["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            PROOF
        );
        assert!(assistant.get("reasoning_content").is_none());
    }
}
