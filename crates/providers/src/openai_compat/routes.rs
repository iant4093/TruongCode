//! Resolve exact provider endpoints and bind provider-owned Chat metadata
//! to the credential, route, session, preceding message and canonical reply.
//! No private metadata can supply tool names or arguments.

use super::{content, CompletionRequest, Message, MessagePart, Role, StreamChunk};
use opencode_core::ProviderReplay;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

pub(super) const MAX_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_PARTS: usize = 8192;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChatArguments {
    String,
    StringOrObject,
}

/// Apply native Chat Completions validation only on verified direct routes.
/// Use the configured URL before request construction trims extra slashes.
pub(super) fn direct_chat(provider: &str, configured: &str) -> Option<ChatArguments> {
    let base = configured.strip_suffix('/').unwrap_or(configured);
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    match (provider, base) {
        ("mistral", "https://api.mistral.ai/v1") => Some(ChatArguments::StringOrObject),
        ("openai", "https://api.openai.com/v1")
        | ("opencode", "https://opencode.ai/inference/openai/v1")
        | ("google", "https://generativelanguage.googleapis.com/v1beta/openai")
        | ("openrouter", "https://openrouter.ai/api/v1")
        | ("meta", "https://api.meta.ai/v1")
        | ("deepseek", "https://api.deepseek.com/v1" | "https://api.deepseek.com")
        | ("xai", "https://api.x.ai/v1" | "https://api.grok.com/v1")
        | ("groq", "https://api.groq.com/openai/v1")
        | ("togetherai", "https://api.together.ai/v1")
        | ("fireworks", "https://api.fireworks.ai/inference/v1")
        | ("cerebras", "https://api.cerebras.ai/v1")
        | ("vercel", "https://ai-gateway.vercel.sh/v1") => Some(ChatArguments::String),
        _ => None,
    }
}

/// <https://opencode.ai/docs/console/models/> lists Muse Ember Free on
/// Responses. Explicit endpoint overrides, including Chat, remain literal.
pub(super) fn opencode_responses(provider: &str, base: &str, model: &str) -> bool {
    provider == "opencode"
        && base.trim_end_matches('/') == "https://opencode.ai/inference/openai/v1"
        && model == "muse-ember-1.1-free"
}

/// Setup uses this exact placeholder for a custom provider saved without
/// a key. Only a loopback API may treat it as anonymous. A provider ID,
/// URL substring, or similarly named real credential is not sufficient.
pub(super) fn keyless_local(endpoint: &str, credential: &str) -> bool {
    if credential != "local-no-key" {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
}

/// Shared and placeholder tokens cannot authenticate stored private history.
/// Limit replay on these routes to the current process. This key never changes
/// the actual HTTP authorization header or grants access to the API.
pub(super) fn responses_scope(
    provider: &str,
    endpoint: &str,
    model: &str,
    credential: &str,
) -> super::Scope {
    let public = endpoint
        .strip_suffix("/responses")
        .is_some_and(|base| opencode_responses(provider, base, model))
        && matches!(credential.trim(), "" | "public");
    if public || keyless_local(endpoint, credential) {
        static NONCE: std::sync::OnceLock<Uuid> = std::sync::OnceLock::new();
        let nonce = NONCE.get_or_init(Uuid::new_v4);
        return super::Scope::new(provider, endpoint, model, &format!("{nonce}\0{credential}"));
    }
    super::Scope::new(provider, endpoint, model, credential)
}

pub(super) struct Binding {
    key: Option<[u8; 32]>,
    session: Option<Uuid>,
    previous: Option<[u8; 32]>,
}

impl Binding {
    pub(super) fn new(
        domain: &'static str,
        provider: &str,
        endpoint: &str,
        model: &str,
        credential: &str,
    ) -> Self {
        let key = (!credential.trim().is_empty())
            .then(|| crate::replay_key(domain, provider, endpoint, model, credential));
        Self {
            key,
            session: None,
            previous: None,
        }
    }

    pub(super) fn bind(&mut self, request: &CompletionRequest) {
        let Some(previous) = request.messages.last() else {
            return;
        };
        let session = previous.session_id;
        if !session.is_nil() && request.messages.iter().all(|msg| msg.session_id == session) {
            self.session = Some(session);
            self.previous = self.anchor(previous);
        }
    }

    /// Available only after every message was bound to the same non-nil ID.
    pub(super) fn session(&self) -> Option<Uuid> {
        self.session
    }

    /// Limit a new completion to the final message of the bound request.
    pub(super) fn request_anchor(&self) -> Option<[u8; 32]> {
        self.previous
    }

    /// Rebuild the same binding from persisted history. A copied assistant
    /// reply may never borrow an anchor from another owner.
    pub(super) fn replay_anchor(&self, previous: &Message, message: &Message) -> Option<[u8; 32]> {
        if message.role != Role::Assistant || message.session_id != self.session? {
            return None;
        }
        self.anchor(previous)
    }

    fn anchor(&self, previous: &Message) -> Option<[u8; 32]> {
        if previous.session_id != self.session? {
            return None;
        }
        let mut mac = blake3::Hasher::new_keyed(&self.key?);
        serde_json::to_writer(&mut mac, previous).ok()?;
        Some(mac.finalize().into())
    }

    pub(super) fn restore<'a>(
        &self,
        provider: &str,
        previous: &Message,
        message: &'a Message,
    ) -> Option<(&'a [MessagePart], &'a [Value])> {
        let parts = match message.parts.split_last()? {
            (MessagePart::StepMeta { .. }, earlier) => earlier,
            _ => &message.parts,
        };
        let (MessagePart::ProviderReplay(record), visible) = parts.split_last()? else {
            return None;
        };
        if record.provider != provider || visible.len() > MAX_PARTS {
            return None;
        }
        let raw = record.data["blocks"].as_array()?;
        if raw.len() > MAX_PARTS {
            return None;
        }

        if record.data.as_object()?.len() != 2 {
            return None;
        }
        let expected = blake3::Hash::from_hex(record.data["tag"].as_str()?).ok()?;
        if expected != tag(self.replay_anchor(previous, message)?, raw, visible)? {
            return None;
        }
        Some((visible, raw))
    }
}

fn tag(anchor: [u8; 32], blocks: &[Value], parts: &[MessagePart]) -> Option<blake3::Hash> {
    let mut mac = blake3::Hasher::new_keyed(&anchor);
    serde_json::to_writer(&mut mac, blocks).ok()?;
    for part in parts {
        match part {
            MessagePart::ToolCall {
                call_id,
                name,
                arguments,
            } => {
                let mut args = arguments.clone();
                args.sort_all_objects();
                serde_json::to_writer(&mut mac, &(call_id, name, args)).ok()?;
            }
            MessagePart::Text { .. }
            | MessagePart::Reasoning {
                signature: None, ..
            } => {
                serde_json::to_writer(&mut mac, part).ok()?;
            }
            _ if content::is_origin(part) => {
                serde_json::to_writer(&mut mac, part).ok()?;
            }
            _ => return None,
        }
    }
    Some(mac.finalize())
}

/// Mirror only the assistant parts needed to authenticate a completed
/// message. Capture can fail independently of ordinary text and tool output.
pub(super) struct Transcript {
    anchor: [u8; 32],
    visible: Vec<MessagePart>,
    calls: HashMap<String, (usize, String)>,
    pub(super) bytes: usize,
}

impl Transcript {
    pub(super) fn new(binding: Binding) -> Option<Self> {
        Some(Self {
            anchor: binding.request_anchor()?,
            visible: Vec::new(),
            calls: HashMap::new(),
            bytes: MAX_BYTES,
        })
    }

    /// Late OpenRouter descriptors may identify an exact span of scalar
    /// text that is already in the public transcript. Never manufacture text
    /// or bridge a non-reasoning block when resolving a descriptor.
    pub(super) fn reasoning_at(&self, mut offset: usize) -> Option<&str> {
        for part in &self.visible {
            if let MessagePart::Reasoning {
                text,
                signature: None,
            } = part
            {
                if offset < text.len() {
                    return text.get(offset..);
                }
                offset = offset.checked_sub(text.len())?;
            }
        }
        None
    }

    pub(super) fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        match chunk {
            StreamChunk::ProviderReplay(origin) => {
                self.visible
                    .push(MessagePart::ProviderReplay(origin.clone()));
            }
            StreamChunk::TextDelta(value) | StreamChunk::ReasoningDelta(value) => {
                self.bytes = self.bytes.checked_sub(value.len())?;
                let thinking = matches!(chunk, StreamChunk::ReasoningDelta(_));
                match (thinking, self.visible.last_mut()) {
                    (true, Some(MessagePart::Reasoning { text, .. }))
                    | (false, Some(MessagePart::Text { text })) => text.push_str(value),
                    (true, _) => self.visible.push(MessagePart::reasoning(value, None)),
                    (false, _) => self.visible.push(MessagePart::text(value)),
                }
            }
            StreamChunk::ToolCallStart { call_id, name } => {
                self.bytes = self
                    .bytes
                    .checked_sub(call_id.len())?
                    .checked_sub(name.len())?;
                if self
                    .calls
                    .insert(call_id.clone(), (self.visible.len(), String::new()))
                    .is_some()
                {
                    return None;
                }
                self.visible
                    .push(MessagePart::tool_call(call_id, name, Value::Null));
            }
            StreamChunk::ToolCallArgsDelta { call_id, delta } => {
                self.bytes = self.bytes.checked_sub(delta.len())?;
                self.calls.get_mut(call_id)?.1.push_str(delta);
            }
            _ => {}
        }
        (self.visible.len() <= MAX_PARTS).then_some(())
    }

    pub(super) fn finish(mut self, provider: &str, blocks: impl Serialize) -> Option<StreamChunk> {
        for (position, raw) in self.calls.into_values() {
            let MessagePart::ToolCall { arguments, .. } = self.visible.get_mut(position)? else {
                return None;
            };
            if !raw.trim().is_empty() {
                *arguments = serde_json::from_str(&raw).ok()?;
                if !arguments.is_object() {
                    return None;
                }
            }
        }

        let mut blocks = serde_json::to_value(blocks).ok()?;
        blocks.sort_all_objects();
        let tag = tag(self.anchor, blocks.as_array()?, &self.visible)?
            .to_hex()
            .to_string();
        Some(StreamChunk::ProviderReplay(ProviderReplay {
            provider: provider.into(),
            data: json!({"blocks":blocks,"tag":tag}),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openai_compat::{
        OpenAiCompatConfig, OpenAiCompatProvider, PrivateHistory, Protocol, ProviderError,
        ReasoningEffort, ResponseState, Scope,
    };

    const OPENCODE: &str = "https://opencode.ai/inference/openai/v1";
    const MUSE: &str = "muse-ember-1.1-free";
    const ROUTER: &str = "https://openrouter.ai/api/v1";
    const MODEL: &str = "anthropic/claude-fable-5.2";
    const KEY: &str = "test-credential";
    const DEEPSEEK: &str = "https://api.deepseek.com/v1";

    fn client(provider: &str, url: &str, key: &str) -> OpenAiCompatProvider {
        OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: url.into(),
            api_key: key.into(),
        })
        .with_provider_id(provider)
    }

    fn message(id: u128, role: Role, parts: Vec<MessagePart>) -> Message {
        Message {
            id: Uuid::from_u128(id),
            session_id: Uuid::from_u128(90),
            role,
            parts,
            created_at: 10,
        }
    }

    fn request(model: &str) -> CompletionRequest {
        CompletionRequest {
            model_id: model.into(),
            system_prompt: "Test".into(),
            messages: vec![message(1, Role::User, vec![MessagePart::text("Inspect")])],
            tools: Vec::new(),
            max_tokens: 512,
            temperature: None,
            reasoning_effort: Some(ReasoningEffort::Max),
            prompt_cache_breakpoints: Vec::new(),
        }
    }

    fn stream(client: &OpenAiCompatProvider, req: &CompletionRequest) -> ResponseState {
        let (_, protocol, _) = client.prepare(req, false).unwrap();
        let mut state = ResponseState::new(Box::pin(futures::stream::empty()), KEY.into());
        state.set_protocol(protocol);
        state
    }

    #[test]
    fn gpt_54_mini_uses_standard_functions_on_the_direct_responses_route() {
        use opencode_core::Provider;

        let endpoint = "https://api.openai.com/v1/responses";
        let provider = client("openai", endpoint, KEY);
        let mut req = request("gpt-5.4-mini");
        req.max_tokens = 128_000;
        req.tools.push(opencode_core::ToolDefinition::new(
            "apply_patch",
            "Apply changes",
            json!({"type":"object","properties":{}}),
        ));
        assert!(provider.supports_tool_documents(&req.model_id));
        assert!(provider.native_compactor(&req.model_id).is_some());
        assert!(!provider.supports_fast_mode(&req.model_id));
        for effort in [
            None,
            Some(ReasoningEffort::Low),
            Some(ReasoningEffort::Medium),
            Some(ReasoningEffort::High),
            Some(ReasoningEffort::XHigh),
        ] {
            req.reasoning_effort = effort;
            let (url, protocol, body) = provider.prepare(&req, false).unwrap();
            assert_eq!(url, endpoint);
            assert!(matches!(
                protocol,
                Protocol::Responses {
                    report_tier: false,
                    ..
                }
            ));
            assert_eq!(body["tools"][0]["type"], "function");
            assert_eq!(body["tools"][0]["name"], "apply_patch");
            assert_eq!(body["max_output_tokens"], 128_000);
            assert_eq!(
                body.get("reasoning").cloned(),
                effort.map(|value| json!({"effort":value,"summary":"auto"}))
            );
            assert!(body.get("service_tier").is_none());
        }
        assert!(matches!(
            provider.prepare(&req, true),
            Err(ProviderError::Unsupported { .. })
        ));
    }

    #[test]
    fn ministral_replays_an_object_argument_tool_turn_without_reasoning_controls() {
        const ENDPOINT: &str = "https://api.mistral.ai/v1/chat/completions";
        const MODEL: &str = "ministral-8b-2512";
        let provider = client("mistral", "https://api.mistral.ai/v1", KEY);
        let mut req = request(MODEL);
        req.reasoning_effort = None;
        req.temperature = Some(0.5);
        req.tools.push(opencode_core::ToolDefinition::new(
            "record",
            "Record value",
            json!({"type":"object","properties":{"n":{"type":"integer"}}}),
        ));
        let (url, protocol, first) = provider.prepare(&req, false).unwrap();
        assert_eq!(url, ENDPOINT);
        assert!(matches!(protocol, Protocol::Chat));
        assert_eq!(first["model"], MODEL);
        assert_eq!(first["temperature"], 0.5);
        assert_eq!(first["tools"][0]["function"]["name"], "record");
        for key in ["reasoning_effort", "reasoning", "thinking", "service_tier"] {
            assert!(first.get(key).is_none(), "{key}");
        }

        let mut state = ResponseState::new(Box::pin(futures::stream::empty()), KEY.into());
        state.configure(&provider, protocol);
        state.handle_json(&json!({"choices":[{"index":0,"delta":{"tool_calls":[
            {"index":0,"id":"abc123456","type":"function","function":{"name":"record","arguments":{"n":7}}}
        ]},"finish_reason":"tool_calls"}]}));
        state.finalize_on_eof();
        let chunks = state
            .queue
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let [StreamChunk::ToolCallStart { call_id, name }, StreamChunk::ToolCallArgsDelta {
            call_id: owner,
            delta,
        }, StreamChunk::Done { stop_reason }] = chunks.as_slice()
        else {
            panic!("expected one complete tool call, got {chunks:?}");
        };
        assert_eq!(call_id, "abc123456");
        assert_eq!(call_id, owner);
        assert_eq!(name, "record");
        assert_eq!(stop_reason, "tool_calls");
        let args: Value = serde_json::from_str(delta).unwrap();
        assert_eq!(args, json!({"n":7}));
        req.messages.push(message(
            2,
            Role::Assistant,
            vec![MessagePart::tool_call(call_id, name, args)],
        ));
        req.messages.push(message(
            3,
            Role::Tool,
            vec![MessagePart::tool_result(call_id, name, "ok", false, false)],
        ));
        let (_, _, followup) = provider.prepare(&req, false).unwrap();
        let rows = &followup["messages"];
        assert_eq!(rows[1], first["messages"][1]);
        assert_eq!(rows[2]["tool_calls"][0]["id"], "abc123456");
        assert_eq!(
            rows[2]["tool_calls"][0]["function"]["arguments"],
            r#"{"n":7}"#
        );
        assert_eq!(rows[3]["tool_call_id"], "abc123456");
        assert_eq!(rows[3]["content"], "ok");
    }

    #[test]
    fn openai_chat_history_limits_only_verified_direct_routes() {
        let id = format!("call_{}", "a".repeat(48));
        let mut req = request("gpt-4.1");
        req.messages.extend([
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call(&id, "read", json!({"path":id}))],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result(&id, "read", &id, false, false)],
            ),
        ]);
        let original = req.messages.clone();
        for (provider, base, direct) in [
            ("openai", "https://api.openai.com/v1", true),
            ("openai", "https://api.openai.com/v1/", true),
            ("openai", "https://api.openai.com/v1/chat/completions", true),
            (
                "openai",
                "https://api.openai.com/v1/chat/completions/",
                true,
            ),
            ("alias", "https://api.openai.com/v1", false),
            ("openai", "https://api.openai.com/v1//", false),
            (
                "openai",
                "https://api.openai.com/v1/chat/completions//",
                false,
            ),
            ("openai", "https://example.invalid/v1", false),
            ("openai", "https://api.openai.com/other", false),
            ("gateway", "https://example.invalid/v1", false),
            ("opencode", OPENCODE, false),
        ] {
            let client = client(provider, base, KEY);
            let (_, protocol, body) = client.prepare(&req, false).unwrap();
            assert!(matches!(protocol, Protocol::Chat));
            let expected = if direct { &id[..40] } else { id.as_str() };
            let rows = &body["messages"];
            let call = &rows[2]["tool_calls"][0];
            assert_eq!(call["id"], expected, "{provider} {base}");
            assert_eq!(
                serde_json::from_str::<Value>(call["function"]["arguments"].as_str().unwrap())
                    .unwrap()["path"],
                id
            );
            assert_eq!(rows[3]["tool_call_id"], expected);
            assert_eq!(rows[3]["content"], id);
        }
        let responses = client("openai", "https://api.openai.com/v1/responses", KEY);
        let (_, protocol, body) = responses.prepare(&req, false).unwrap();
        assert!(matches!(protocol, Protocol::Responses { .. }));
        assert_eq!(body["input"][1]["call_id"], id);
        assert_eq!(body["input"][2]["call_id"], id);
        let mistral = client("mistral", "https://api.mistral.ai/v1", KEY);
        let mut other = req.clone();
        other.model_id = "mistral-large-latest".into();
        other.reasoning_effort = None;
        let (_, _, ordinary) = mistral.prepare(&other, false).unwrap();
        assert_eq!(ordinary["messages"][2]["tool_calls"][0]["id"], id);
        assert_eq!(ordinary["messages"][3]["tool_call_id"], id);
        // Only a verified native Mistral route uses nine-character IDs.
        other.model_id = "mistral-medium-2604".into();
        let (_, _, body) = mistral.prepare(&other, false).unwrap();
        let projected = &body["messages"][2]["tool_calls"][0]["id"];
        assert_eq!(projected.as_str().unwrap().len(), 9);
        assert_eq!(*projected, body["messages"][3]["tool_call_id"]);
        let direct = client("openai", "https://api.openai.com/v1", KEY);
        let (_, _, other) = direct
            .prepare_at(
                &req,
                false,
                "https://example.invalid/v1/chat/completions".into(),
            )
            .unwrap();
        assert_eq!(other["messages"][2]["tool_calls"][0]["id"], id);
        assert_eq!(req.messages, original);
    }

    #[test]
    fn openai_chat_history_reserves_short_ids_and_pairs_reused_or_colliding_prefixes() {
        let client = client("openai", "https://api.openai.com/v1", KEY);
        let prefix = "a".repeat(40);
        let ids = [
            format!("{prefix}1"),
            format!("{prefix}2"),
            prefix,
            format!("{}_1", "a".repeat(38)),
            "x".repeat(39),
            "△".repeat(40),
            "猫".repeat(41),
        ];
        let mut req = request("gpt-4.1");
        req.messages.extend([
            message(
                2,
                Role::Assistant,
                ids.iter()
                    .map(|id| MessagePart::tool_call(id, "read", json!({})))
                    .collect(),
            ),
            message(
                3,
                Role::Tool,
                ids.iter()
                    .rev()
                    .map(|id| MessagePart::tool_result(id, "read", id, false, false))
                    .collect(),
            ),
            message(
                4,
                Role::Assistant,
                vec![
                    MessagePart::tool_call(&ids[0], "read", json!({})),
                    MessagePart::tool_result(&ids[0], "read", "next", true, false),
                ],
            ),
        ]);
        let (_, _, body) = client.prepare(&req, false).unwrap();
        assert_eq!(body, client.prepare(&req, false).unwrap().2);
        let rows = body["messages"].as_array().unwrap();
        let calls = rows[2]["tool_calls"].as_array().unwrap();
        let mut seen = std::collections::HashSet::new();
        for (i, id) in ids.iter().enumerate() {
            let wire = calls[i]["id"].as_str().unwrap();
            assert!(seen.insert(wire));
            assert_eq!(wire.chars().count(), id.chars().count().min(40));
            if id.chars().count() <= 40 {
                assert_eq!(wire, id);
            }
            let result = &rows[2 + ids.len() - i];
            assert_eq!(result["tool_call_id"], wire);
            assert_eq!(result["content"], *id);
        }
        assert_eq!(calls[6]["id"], "猫".repeat(40));
        assert_eq!(rows[rows.len() - 2]["tool_calls"][0]["id"], calls[0]["id"]);
        assert_eq!(rows.last().unwrap()["tool_call_id"], calls[0]["id"]);
        req.messages[1]
            .parts
            .push(MessagePart::tool_call(&ids[0], "read", json!({})));
        assert!(
            matches!(client.prepare(&req,false),Err(ProviderError::Unsupported {message}) if !message.contains(&ids[0]))
        );
    }

    #[test]
    fn ordinary_tool_history_restores_omitted_arguments_and_keeps_string_results() {
        let call_id = "abc123456";
        for text in ["", "null", r#"{"count":0}"#, " /\\\" \nline\t△\r\n "] {
            let mut req = request("gpt-4.1");
            req.reasoning_effort = None;
            req.tools.push(opencode_core::ToolDefinition::new(
                "list",
                "list",
                json!({"type":"object","properties":{}}),
            ));
            req.messages.push(message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call(call_id, "list", Value::Null)],
            ));
            req.messages.push(message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result(
                    call_id, "list", text, false, false,
                )],
            ));
            for (id, base, model) in [
                ("gateway", "https://example.invalid/v1", "gpt-4.1"),
                ("openai", "https://api.openai.com/v1", "gpt-4.1"),
                ("openai", "https://api.openai.com/v1/responses", "gpt-4.1"),
                (
                    "google",
                    "https://generativelanguage.googleapis.com/v1beta/openai",
                    "gemini-4-neon",
                ),
                (
                    "google",
                    crate::openai_compat::interactions::ENDPOINT,
                    "gemini-4-neon",
                ),
                (
                    "mistral",
                    "https://api.mistral.ai/v1",
                    "mistral-large-latest",
                ),
            ] {
                let provider = client(id, base, KEY);
                let mut selected = req.clone();
                selected.model_id = model.into();
                let (_, protocol, body) = provider.prepare(&selected, false).unwrap();
                match base {
                    "https://api.openai.com/v1/responses" => {
                        assert!(matches!(protocol, Protocol::Responses { .. }));
                        assert_eq!(body["input"][1]["arguments"], "{}");
                        assert_eq!(
                            body["input"][2],
                            json!({"type":"function_call_output","call_id":call_id,"output":text})
                        );
                    }
                    crate::openai_compat::interactions::ENDPOINT => {
                        assert!(matches!(protocol, Protocol::Interactions(_)));
                        assert_eq!(body["input"][1]["arguments"], json!({}));
                        assert_eq!(body["input"][2]["call_id"], call_id);
                        assert_eq!(body["input"][2]["result"], text);
                    }
                    _ => {
                        assert_eq!(
                            body["messages"][2]["tool_calls"][0]["function"]["arguments"], "{}",
                            "{base}"
                        );
                        assert_eq!(body["messages"][3]["tool_call_id"], call_id);
                        assert_eq!(body["messages"][3]["content"], text);
                    }
                }
                assert!(
                    matches!(&selected.messages[1].parts[0],MessagePart::ToolCall{arguments,..} if arguments.is_null())
                );
            }
        }
    }

    fn deepseek_history(model: &str) -> CompletionRequest {
        deepseek_history_with_aliases(model, false)
    }

    fn deepseek_history_with_aliases(model: &str, mirrored: bool) -> CompletionRequest {
        let provider = client("deepseek", DEEPSEEK, KEY);
        let mut req = request(model);
        req.tools.push(opencode_core::ToolDefinition::new(
            "read",
            "read a file",
            json!({"type":"object"}),
        ));
        req.reasoning_effort = Some(ReasoningEffort::High);
        for with_call in [false, true] {
            let mut state = stream(&provider, &req);
            let mut frames = vec![json!({"reasoning_content":"first "})];
            if with_call {
                frames.push(json!({"tool_calls":[{"index":0,"id":"callX","function":{"name":"read","arguments":"{}"}}]}));
            } else {
                frames.push(json!({"content":"First "}));
            }
            frames.push(json!({"reasoning_content":"second."}));
            if !with_call {
                frames.push(json!({"content":"answer."}));
            }
            for mut delta in frames {
                if mirrored && delta.get("reasoning_content").is_some() {
                    delta["reasoning"] = json!("other field");
                    delta["reasoning_details"] =
                        json!([{"type":"reasoning.summary","summary":"alternative summary"}]);
                }
                state.handle_json(&json!({"choices":[{"delta":delta}]}));
            }
            let finish = if with_call { "tool_calls" } else { "stop" };
            state.handle_json(&json!({"choices":[{"finish_reason":finish}]}));
            state.finalize_on_eof();
            let mut parts = Vec::new();
            for item in state.queue {
                match item.unwrap() {
                    StreamChunk::ProviderReplay(record) => {
                        let raw = record.data.to_string();
                        assert!(
                            !raw.contains("first ")
                                && !raw.contains("second.")
                                && !raw.contains(KEY)
                        );
                        parts.push(MessagePart::ProviderReplay(record));
                    }
                    StreamChunk::ReasoningDelta(text) => {
                        parts.push(MessagePart::reasoning(text, None))
                    }
                    StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
                    StreamChunk::ToolCallStart { call_id, name } => {
                        parts.push(MessagePart::tool_call(call_id, name, json!({})))
                    }
                    StreamChunk::ToolCallArgsDelta { delta, .. } => assert_eq!(delta, "{}"),
                    StreamChunk::Done { stop_reason } => assert_eq!(stop_reason, finish),
                    _ => panic!("unexpected output"),
                }
            }
            assert!(
                matches!(parts.last(),Some(MessagePart::ProviderReplay(record)) if record.provider == "deepseek_chat")
            );
            parts.push(MessagePart::step_meta(model, 12, 8, 0, 0, 0.0));
            if with_call {
                req.messages.push(message(4, Role::Assistant, parts));
                req.messages.push(message(
                    5,
                    Role::Tool,
                    vec![MessagePart::tool_result(
                        "callX", "read", "file", false, false,
                    )],
                ));
            } else {
                req.messages.push(message(2, Role::Assistant, parts));
                req.messages.push(message(
                    3,
                    Role::User,
                    vec![MessagePart::text("Use a tool")],
                ));
            }
        }
        serde_json::from_value(serde_json::to_value(req).unwrap()).unwrap()
    }

    #[test]
    fn deepseek_keeps_all_native_reasoning_in_order_only_when_tools_are_enabled() {
        for model in ["deepseek-flash", "deepseek-v4-flash", "deepseek-v4-pro"] {
            let mut req = deepseek_history(model);
            let provider = client("deepseek", DEEPSEEK, KEY);
            let (_, protocol, body) = provider.prepare(&req, false).unwrap();
            assert!(matches!(
                protocol.private_history(&body),
                Some(PrivateHistory::DeepSeek)
            ));
            assert_eq!(body["thinking"], json!({"type":"enabled"}));
            assert_eq!(body["reasoning_effort"], "high");
            assert!(body.get("reasoning").is_none());
            let rows = body["messages"].as_array().unwrap();
            assert_eq!(rows.len(), 6);
            assert_eq!(rows[2]["content"], "First answer.");
            assert_eq!(rows[2]["reasoning_content"], "first second.");
            assert_eq!(rows[4]["reasoning_content"], "first second.");
            assert_eq!(rows[4]["tool_calls"][0]["id"], rows[5]["tool_call_id"]);
            assert!(rows[4]["content"].is_null());
            assert!(rows[3].get("reasoning_content").is_none());
            assert!(rows[5].get("reasoning_content").is_none());
            req.tools.clear();
            req.reasoning_effort = None;
            let (_, protocol, body) = provider.prepare(&req, false).unwrap();
            assert!(protocol.private_history(&body).is_none());
            assert!(body.get("tools").is_none() && body.get("thinking").is_none());
            assert!(!body.to_string().contains("reasoning_content"));
            assert!(!body.to_string().contains("first second."));
        }
    }

    #[test]
    fn deepseek_native_reasoning_stays_bound_when_mirrored_to_a_summary() {
        let model = "deepseek-v4-pro";
        let req = deepseek_history_with_aliases(model, true);
        let provider = client("deepseek", DEEPSEEK, KEY);
        let (_, _, body) = provider.prepare(&req, false).unwrap();
        for index in [2, 4] {
            assert_eq!(
                body["messages"][index]["reasoning_content"],
                "first second."
            );
        }
        assert_eq!(body["messages"][4]["tool_calls"][0]["id"], "callX");
        assert!(!body.to_string().contains("alternative summary"));
        assert!(!body.to_string().contains("other field"));

        for api in [
            client("deepseek", DEEPSEEK, "rotated"),
            client("alias", DEEPSEEK, KEY),
            client("deepseek", "https://example.invalid/v1", KEY),
        ] {
            let (_, protocol, body) = api.prepare(&req, false).unwrap();
            assert!(protocol.private_history(&body).is_none());
            assert!(!body.to_string().contains("first second."));
        }
        let mut altered = req.clone();
        altered.messages[2].parts[0] = MessagePart::text("changed");
        let (_, _, body) = provider.prepare(&altered, false).unwrap();
        assert_eq!(body["messages"][4]["reasoning_content"], "");
    }

    #[test]
    fn mirrored_scalar_does_not_reorder_typed_or_custom_reasoning() {
        let model = "deepseek-v4-pro";
        let mut req = request(model);
        req.tools.push(opencode_core::ToolDefinition::new(
            "read",
            "read",
            json!({"type":"object"}),
        ));
        for (id, url, typed, expected) in [
            ("alias", DEEPSEEK, false, "summary"),
            ("deepseek", "https://example.invalid/v1", false, "summary"),
            ("deepseek", DEEPSEEK, true, "ordered"),
        ] {
            let mut state = stream(&client(id, url, KEY), &req);
            let mut delta = json!({"reasoning_content":"native","reasoning_details":[{"type":"reasoning.summary","summary":"summary"}]});
            if typed {
                delta["content"] = json!([{"type":"thinking","thinking":"ordered"}]);
            }
            state.handle_json(&json!({"choices":[{"delta":delta,"finish_reason":"stop"}]}));
            state.finalize_on_eof();
            let mut seen = Vec::new();
            for item in state.queue {
                match item.unwrap() {
                    StreamChunk::ReasoningDelta(text) => seen.push(text),
                    StreamChunk::ProviderReplay(record) => {
                        assert_eq!(record.provider, "chat_content")
                    }
                    StreamChunk::Done { stop_reason } => assert_eq!(stop_reason, "stop"),
                    _ => panic!("unexpected event"),
                }
            }
            assert_eq!(seen, [expected]);
        }
    }

    #[test]
    fn deepseek_rejects_forged_records_and_does_not_send_traces_across_routes() {
        let req = deepseek_history("deepseek-flash");
        for (id, endpoint, key, model) in [
            ("deepseek", DEEPSEEK, KEY, "deepseek-v4-pro"),
            ("other", DEEPSEEK, KEY, "deepseek-flash"),
            ("deepseek", DEEPSEEK, "rotated", "deepseek-flash"),
            ("deepseek", DEEPSEEK, "", "deepseek-flash"),
            (
                "deepseek",
                "https://api.deepseek.com",
                KEY,
                "deepseek-flash",
            ),
            (
                "deepseek",
                "https://api.deepseek.com.invalid/v1",
                KEY,
                "deepseek-flash",
            ),
            (
                "deepseek",
                "https://api.deepseek.com/v1/responses",
                KEY,
                "deepseek-flash",
            ),
            ("deepseek", DEEPSEEK, KEY, "deepseek-flash-custom"),
            (
                "openrouter",
                ROUTER,
                KEY,
                "deepseek/deepseek-v4.1-flash-1214",
            ),
        ] {
            let mut variant = req.clone();
            variant.model_id = model.into();
            let (_, protocol, body) = client(id, endpoint, key).prepare(&variant, false).unwrap();
            assert!(protocol.private_history(&body).is_none());
            let wire = body.to_string();
            assert!(
                !wire.contains("first ")
                    && !wire.contains("second.")
                    && !wire.contains("deepseek_chat")
            );
            assert!(wire.contains("callX"));
            if matches!(protocol, Protocol::Chat) {
                assert!(body.get("thinking").is_none());
                assert_eq!(body["reasoning_effort"], "high");
            }
        }
        for case in 0..5 {
            let mut changed = req.clone();
            match case {
                0 => changed.messages[2].parts[0] = MessagePart::text("Changed"),
                1 => changed.messages[3].parts[1] = MessagePart::reasoning("forged", None),
                2 => {
                    changed.messages[3].parts[2] =
                        MessagePart::tool_call("callX", "edit", json!({}))
                }
                3 => {
                    let message = &mut changed.messages[3];
                    let index = message.parts.len() - 2;
                    let MessagePart::ProviderReplay(record) = &mut message.parts[index] else {
                        panic!()
                    };
                    record.data["tag"] = "forged".into();
                }
                _ => changed.messages[3].session_id = Uuid::from_u128(999),
            }
            let (_, _, body) = client("deepseek", DEEPSEEK, KEY)
                .prepare(&changed, false)
                .unwrap();
            assert_eq!(body["messages"][4]["reasoning_content"], "");
            assert_eq!(body["messages"][4]["tool_calls"][0]["id"], "callX");
            assert!(!body.to_string().contains("forged"));
        }
    }

    #[test]
    fn deepseek_keeps_imported_and_non_native_traces_display_only() {
        let provider = client("deepseek", DEEPSEEK, KEY);
        let mut req = request("deepseek-v4-pro");
        req.tools.push(opencode_core::ToolDefinition::new(
            "read",
            "read",
            json!({}),
        ));
        let StreamChunk::ProviderReplay(origin) = content::origin() else {
            panic!()
        };
        req.messages.push(message(
            2,
            Role::Assistant,
            vec![
                MessagePart::ProviderReplay(origin),
                MessagePart::reasoning("private-import", None),
                MessagePart::text("Visible."),
            ],
        ));
        let (_, _, body) = provider.prepare(&req, false).unwrap();
        assert_eq!(body["messages"][2]["reasoning_content"], "");
        assert_eq!(body["messages"][2]["content"], "Visible.");
        for delta in [
            json!({"reasoning_text":"Visible summary."}),
            json!({"content":[{"type":"thinking","thinking":"Visible summary."}]}),
            json!({"reasoning_details":[{"type":"reasoning.summary","summary":"Visible summary."}]}),
        ] {
            let mut state = stream(&provider, &req);
            state.handle_json(&json!({"choices":[{"delta":delta,"finish_reason":"stop"}]}));
            state.finalize_on_eof();
            assert_eq!(state.queue.pop_front(), Some(Ok(content::origin())));
            assert_eq!(
                state.queue.pop_front(),
                Some(Ok(StreamChunk::ReasoningDelta("Visible summary.".into())))
            );
            assert!(matches!(
                state.queue.pop_front(),
                Some(Ok(StreamChunk::Done { .. }))
            ));
            assert!(state.queue.is_empty());
        }
    }

    #[test]
    fn opencode_muse_uses_responses_only_on_the_exact_bundled_route() {
        for base in [OPENCODE.to_owned(), format!("{OPENCODE}/")] {
            let provider = client("opencode", &base, KEY);
            let mut req = request(MUSE);
            req.reasoning_effort = Some(ReasoningEffort::Minimal);
            let (endpoint, protocol, body) = provider.prepare(&req, false).unwrap();
            assert_eq!(endpoint, format!("{OPENCODE}/responses"));
            assert!(matches!(
                protocol,
                Protocol::Responses {
                    report_tier: false,
                    ..
                }
            ));
            assert_eq!(body["store"], false);
            assert_eq!(body["stream"], true);
            assert_eq!(body["input"][0]["content"], "Inspect");
            assert_eq!(
                body["reasoning"],
                json!({"effort":"minimal","summary":"auto"})
            );
            assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
            assert!(body.get("messages").is_none() && body.get("reasoning_effort").is_none());
            assert!(provider.prepare(&req, true).is_err());
        }
        for (id, base, model) in [
            ("opencode", OPENCODE, "big-pickle"),
            ("opencode", OPENCODE, "muse-ember-1.1"),
            ("opencode", OPENCODE, "muse-ember-1.1-free-custom"),
            ("opencode", OPENCODE, "subq-savant-1.4-free"),
            ("custom", OPENCODE, MUSE),
            (
                "opencode",
                "https://opencode.ai/inference/openai/v1/chat/completions/",
                MUSE,
            ),
            (
                "opencode",
                "https://opencode.ai.invalid/inference/openai/v1",
                MUSE,
            ),
            ("opencode", "http://opencode.ai/inference/openai/v1", MUSE),
            (
                "opencode",
                "https://opencode.ai/inference/openai/v1/custom",
                MUSE,
            ),
        ] {
            let (endpoint, protocol, body) = client(id, base, KEY)
                .prepare(&request(model), false)
                .unwrap();
            assert!(endpoint.ends_with("/chat/completions"));
            assert!(!endpoint.ends_with("/chat/completions/chat/completions"));
            assert!(matches!(protocol, Protocol::Chat));
            assert_eq!(body["reasoning_effort"], "max");
            assert!(body.get("input").is_none());
        }
    }

    #[test]
    fn responses_unowned_requests_keep_visible_output_and_usage_without_private_items() {
        for case in ["owned", "nil", "mixed", "empty", "blank_key", "public_key"] {
            let mut req = request("gpt-6.3-astra");
            let mut key = KEY;
            match case {
                "owned" => {}
                "nil" => req.messages[0].session_id = Uuid::nil(),
                "mixed" => req
                    .messages
                    .insert(0, Message::text(Uuid::new_v4(), Role::User, "Earlier", 0)),
                "empty" => req.messages.clear(),
                "blank_key" => key = "",
                "public_key" => key = "public",
                _ => unreachable!(),
            }
            let client = client("openai", "https://api.openai.com/v1/responses", key);
            let mut state = stream(&client, &req);
            state.handle_event("", &json!({"type":"response.completed","response":{
                "status":"completed","usage":{"input_tokens":23,"output_tokens":5},
                "output":[
                    {"type":"reasoning","id":"rs_1","encrypted_content":"private-state","summary":[]},
                    {"type":"message","id":"msg_1","role":"assistant","phase":"final_answer",
                     "content":[{"type":"output_text","text":"Visible."}]}
                ]
            }}).to_string());
            let chunks = state
                .queue
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert!(chunks
                .iter()
                .any(|item| matches!(item, StreamChunk::TextDelta(text) if text == "Visible.")));
            assert!(chunks
                .iter()
                .any(|item| matches!(item, StreamChunk::Usage(usage) if usage.output_tokens == 5)));
            assert!(
                matches!(chunks.last(), Some(StreamChunk::Done { stop_reason }) if stop_reason == "stop")
            );
            assert_eq!(
                chunks
                    .iter()
                    .filter(|item| matches!(item, StreamChunk::ProviderReplay(_)))
                    .count(),
                usize::from(case == "owned"),
                "{case}"
            );
            assert!(!format!("{chunks:?}").contains("private-state"));
        }
    }

    #[test]
    fn responses_v1_native_checkpoint_still_opens_but_unscoped_assistant_items_do_not() {
        use opencode_core::agent::{NativeBoundary, NativeCheckpoint, NativeCompactor};

        // Both examples came from the previous production serializer with
        // this test's synthetic account and fixed message IDs. Only the
        // checkpoint already verified its source session and exact rows.
        let native = client("openai", "https://api.openai.com/v1/responses", KEY);
        let mut req = request("gpt-6.3-astra");
        let prompt = &req.messages[0];
        let boundary = NativeBoundary {
            id: Uuid::from_u128(2),
            session_id: prompt.session_id,
            cutoff: prompt.id,
            tail: prompt.id,
            created_at: 11,
        };
        let output =
            json!([{"encrypted_content":"synthetic-window","id":"cmp_frozen","type":"compaction"}]);
        let checkpoint = NativeCheckpoint {
            boundary,
            state: ProviderReplay {
                provider: "openai_responses_compaction".into(),
                data: json!({
                    "boundary":boundary, "output":output,
                    "tag":"0e59d6a471eba5092675eceef6545df93e7c7a4d6afb4f3a6bb4723e78b18159",
                    "source":"d2396456c9c68c1175fe8b1a4bf0fba6eab6f0c9df359f59ab26b795a0e0074c"
                }),
            },
        };
        assert!(native.accepts_checkpoint(&req.model_id, &checkpoint, &[prompt]));
        let mut compacted = req.clone();
        compacted.messages = vec![Message {
            id: boundary.id,
            session_id: boundary.session_id,
            role: Role::User,
            created_at: boundary.created_at,
            parts: vec![
                MessagePart::compaction("", boundary.cutoff),
                MessagePart::ProviderReplay(checkpoint.state),
            ],
        }];
        assert_eq!(
            native.prepare(&compacted, false).unwrap().2["input"],
            output
        );
        let old = ProviderReplay {
            provider: "openai_responses".into(),
            data: json!({
                "items":[
                    ["rs_legacy",{"encrypted":"synthetic-proof","kind":"reasoning","summary":[]}],
                    ["msg_legacy",{"content":[[{"end":8,"start":0}]],"kind":"message","phase":null}]
                ],
                "tag":"d4a00d4a619e8bc4cddb049cbb817f14c4c5f277a2e66f03b9f6a5ee964030ab"
            }),
        };
        req.messages.push(message(
            2,
            Role::Assistant,
            vec![
                MessagePart::text("Visible."),
                MessagePart::ProviderReplay(old),
            ],
        ));
        let (_, protocol, body) = native.prepare(&req, false).unwrap();
        assert!(protocol.private_history(&body).is_none());
        assert_eq!(
            body["input"],
            json!([
                {"role":"user","content":"Inspect"}, {"role":"assistant","content":"Visible."}
            ])
        );
    }

    #[test]
    fn keyless_local_routes_preserve_real_and_nonlocal_authorization() {
        for (endpoint, key, anonymous) in [
            (
                "http://localhost:1234/v1/chat/completions",
                "local-no-key",
                true,
            ),
            (
                "https://127.1.2.3:8080/team/v1/responses",
                "local-no-key",
                true,
            ),
            ("http://[::1]:11434/v1/responses", "local-no-key", true),
            ("https://api.openai.com/v1/responses", "local-no-key", false),
            (
                "https://localhost.example/v1/responses",
                "local-no-key",
                false,
            ),
            (
                "https://127.0.0.1.invalid/v1/chat/completions",
                "local-no-key",
                false,
            ),
            (
                "http://192.168.0.1/v1/chat/completions",
                "local-no-key",
                false,
            ),
            ("https://localhost/v1/responses", "local-no-key-real", false),
            ("https://localhost/v1/responses", KEY, false),
        ] {
            let adapter = client("gateway", endpoint, key);
            let post = adapter
                .build_post(adapter.client.as_ref().unwrap(), endpoint, &json!({}))
                .unwrap()
                .build()
                .unwrap();
            let auth = post.headers().get("authorization");
            if anonymous {
                assert!(auth.is_none(), "{endpoint}");
            } else {
                assert_eq!(auth.unwrap(), format!("Bearer {key}").as_str());
            }
        }
    }

    #[test]
    fn keyless_local_responses_restore_only_in_process_for_the_same_route() {
        let url = "http://127.0.0.1:1234/v1/responses";
        for key in ["local-no-key", KEY] {
            let mut req = request("local-model");
            let native = client("lab", url, key);
            let mut response = stream(&native, &req);
            response.handle_event("", &json!({"type":"response.completed","response":{
                "status":"completed","output":[
                    {"type":"reasoning","id":"rs_1","encrypted_content":"PRIVATE-proof","summary":[]},
                    {"type":"message","role":"assistant","id":"msg_1","content":[{"type":"output_text","text":"Visible."}]}
                ]
            }}).to_string());
            let mut parts = Vec::new();
            for item in response.queue {
                match item.unwrap() {
                    StreamChunk::ProviderReplay(meta) => {
                        parts.push(MessagePart::ProviderReplay(meta))
                    }
                    StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
                    StreamChunk::Done { .. } => {}
                    _ => panic!("unexpected response chunk"),
                }
            }
            req.messages.push(message(2, Role::Assistant, parts));
            let (_, _, body) = client("lab", url, key).prepare(&req, false).unwrap();
            assert_eq!(body["input"][1]["encrypted_content"], "PRIVATE-proof");
            // A persisted literal credential is sufficient only for a real key.
            let mut literal = Scope::new("lab", url, "local-model", key);
            literal.bind(&req);
            assert_eq!(
                literal
                    .restore(req.messages.first(), &req.messages[1])
                    .is_some(),
                key == KEY
            );
            for next in [
                client("other", url, key),
                client("lab", "http://127.0.0.1:1235/v1/responses", key),
                client("lab", url, "other-key"),
            ] {
                let (_, _, body) = next.prepare(&req, false).unwrap();
                assert!(body.to_string().contains("Visible."));
                assert!(!body.to_string().contains("PRIVATE"));
            }
        }
    }

    #[test]
    fn opencode_responses_replay_bound_to_credential_and_public_tokens_are_process_local() {
        for key in [KEY, "", "public"] {
            let mut req = request(MUSE);
            let native = client("opencode", OPENCODE, key);
            let mut state = stream(&native, &req);
            state.handle_event("", &json!({"type":"response.completed","response":{
                "status":"completed","output":[
                    {"type":"reasoning","id":"rs_1","encrypted_content":"PRIVATE-proof","summary":[]},
                    {"type":"message","role":"assistant","id":"msg_1","content":[{"type":"output_text","text":"Visible."}]}
                ]
            }}).to_string());
            let mut parts = Vec::new();
            for item in state.queue {
                match item.unwrap() {
                    StreamChunk::ProviderReplay(meta) => {
                        parts.push(MessagePart::ProviderReplay(meta))
                    }
                    StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
                    StreamChunk::Done { .. } => {}
                    _ => panic!("unexpected response chunk"),
                }
            }
            req.messages.push(message(2, Role::Assistant, parts));
            let (endpoint, protocol, body) = native.prepare(&req, false).unwrap();
            assert_eq!(body["input"][1]["encrypted_content"], "PRIVATE-proof");
            assert!(matches!(
                protocol.private_history(&body),
                Some(PrivateHistory::Responses)
            ));
            let mut public_key = Scope::new("opencode", &endpoint, MUSE, key);
            public_key.bind(&req);
            assert_eq!(
                public_key
                    .restore(req.messages.first(), &req.messages[1])
                    .is_some(),
                key == KEY
            );
            for next in [
                client("opencode", OPENCODE, "other"),
                client("proxy", &endpoint, key),
                client("opencode", "https://other.invalid/v1/responses", key),
                client("opencode", &format!("{OPENCODE}/chat/completions"), key),
            ] {
                let (_, _, body) = next.prepare(&req, false).unwrap();
                assert!(!body.to_string().contains("PRIVATE"));
                assert!(body.to_string().contains("Visible."));
            }
        }
    }

    fn cache_root() -> &'static std::path::Path {
        std::path::Path::new(if cfg!(windows) {
            r"C:\private\project-one"
        } else {
            "/private/project-one"
        })
    }

    fn scoped_client() -> OpenAiCompatProvider {
        client("openrouter", ROUTER, KEY).with_cache_workspace(cache_root())
    }

    #[test]
    fn openai_affinity_is_stable_only_for_one_private_generation_scope() {
        let path = cache_root();
        let request_a = request("gpt-5.4-mini");
        let make = |url: &str, credential: &str| {
            client("openai", url, credential).with_cache_workspace(path)
        };
        let mut seen = std::collections::HashSet::new();
        for base in [
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/responses",
        ] {
            let provider = make(base, KEY);
            let (url, _, mut body) = provider.prepare(&request_a, false).unwrap();
            assert!(matches!(
                provider.routing_privacy(&body),
                Some(PrivateHistory::Routing)
            ));
            let key = body
                .as_object_mut()
                .unwrap()
                .remove("prompt_cache_key")
                .unwrap();
            let code = key.as_str().unwrap();
            assert_eq!(code.len(), 64);
            assert!(code.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(!code.contains(&request_a.messages[0].session_id.simple().to_string()));
            assert!(seen.insert(key.clone()));
            let (_, _, plain) = client("openai", base, KEY)
                .prepare(&request_a, false)
                .unwrap();
            assert_eq!(
                body, plain,
                "no retention, TTL, account, metadata or extra headers in the body"
            );
            let (_, _, compact) = provider.prepare_at(&request_a, false, url.clone()).unwrap();
            assert!(compact.get("prompt_cache_key").is_none());
            let key_for = |provider: &OpenAiCompatProvider, request: &CompletionRequest| {
                provider.prepare(request, false).unwrap().2["prompt_cache_key"].clone()
            };
            let mut later = request_a.clone();
            later
                .messages
                .push(message(2, Role::Assistant, vec![MessagePart::text("done")]));
            later
                .messages
                .push(message(3, Role::User, vec![MessagePart::text("continue")]));
            for reopened in [base.to_owned(), format!("{base}/"), format!("{url}/")] {
                assert_eq!(key_for(&make(&reopened, KEY), &later), key);
            }
            assert_ne!(key_for(&make(base, "another"), &request_a), key);
            assert_ne!(
                key_for(
                    &client("openai", base, KEY).with_cache_workspace(&path.join("two")),
                    &request_a
                ),
                key
            );
            let other = key_for(&provider, &request("gpt-4.1"));
            assert!(other.is_string() && other != key);
            later.messages[0].session_id = Uuid::new_v4();
            assert!(key_for(&provider, &later).is_null());
            later.messages.truncate(1);
            assert_ne!(key_for(&provider, &later), key);
            later.messages[0].session_id = Uuid::nil();
            assert!(key_for(&provider, &later).is_null());
            later.messages.clear();
            assert!(key_for(&provider, &later).is_null());
            let diagnostic = crate::openai_compat::responses_request::private_error(
                PrivateHistory::Routing,
                400,
                &format!("bad cache {code}"),
                true,
            );
            assert!(!diagnostic.contains(code));
        }
    }

    #[test]
    fn openai_affinity_omits_unverified_and_automatic_routes() {
        let direct = "https://api.openai.com/v1";
        let path = cache_root();
        let absent = |provider: OpenAiCompatProvider, model: &str| {
            let (_, _, body) = provider.prepare(&request(model), false).unwrap();
            assert!(body.get("prompt_cache_key").is_none(), "{model}");
        };
        for (provider, base) in [
            ("custom", direct),
            ("openai", "http://api.openai.com/v1"),
            ("openai", "https://api.openai.com.invalid/v1"),
            ("openai", "https://api.openai.com:443/v1"),
            ("openai", "https://api.openai.com/v1//"),
            ("openai", "https://api.openai.com/v1/proxy/responses"),
            ("openai", "https://api.openai.com/v1?debug"),
            ("openai", "https://api.openai.com/v1/responses//"),
            ("openai", ROUTER),
            ("openai", OPENCODE),
        ] {
            absent(
                client(provider, base, KEY).with_cache_workspace(path),
                "gpt-4.1",
            );
        }
        for key in ["", "  ", " PUBLIC ", "local-no-key"] {
            absent(
                client("openai", direct, key).with_cache_workspace(path),
                "gpt-4.1",
            );
        }
        for root in [std::path::Path::new("relative"), &path.join("../different")] {
            absent(
                client("openai", direct, KEY).with_cache_workspace(root),
                "gpt-4.1",
            );
        }
        let native = || client("openai", direct, KEY).with_cache_workspace(path);
        for model in [
            "openai/gpt-4.1",
            "gpt-4.1-latest",
            "gpt-4.1-test",
            "gpt-5.4-mini\n",
            "gpt-5.6",
            "gpt-6-sol",
            "gateway/alias",
            "custom",
        ] {
            absent(native(), model);
        }
        absent(
            native().with_model_aliases(&std::collections::BTreeMap::from([(
                "gpt-4.1".into(),
                "custom".into(),
            )])),
            "gpt-4.1",
        );
    }

    #[test]
    fn prompt_group_never_changes_request_or_private_session_ownership() {
        for (id, base, model) in [
            (
                "openai",
                "https://api.openai.com/v1/responses",
                "gpt-5.4-mini",
            ),
            ("openai", "https://api.openai.com/v1", "gpt-4.1"),
            ("openrouter", ROUTER, MODEL),
        ] {
            let root = request(model);
            let mut fork = root.clone();
            let parent = root.messages[0].session_id;
            let child = Uuid::from_u128(91);
            fork.messages[0].session_id = child;
            let provider = || client(id, base, KEY).with_cache_workspace(cache_root());
            let body = |provider: &OpenAiCompatProvider, request: &CompletionRequest| {
                provider.prepare(request, false).unwrap().2
            };
            let primary = body(&provider(), &root);
            assert!(primary["prompt_cache_key"].is_string());
            let independent = body(&provider(), &fork);
            assert_ne!(primary["prompt_cache_key"], independent["prompt_cache_key"]);
            let scoped =
                provider().with_cache_group(move |session| (session == child).then_some(parent));
            let (_, protocol, mut grouped) = scoped.prepare(&fork, false).unwrap();
            assert_eq!(grouped["prompt_cache_key"], primary["prompt_cache_key"]);
            grouped["prompt_cache_key"] = independent["prompt_cache_key"].clone();
            assert_eq!(grouped, independent);
            assert_eq!(fork.messages[0].session_id, child);
            if let Protocol::OpenRouter(scope) = protocol {
                assert_eq!(scope.bound_session(), Some(child));
            }
            assert!(body(&scoped, &root).get("prompt_cache_key").is_none());
            let missing = provider().with_cache_group(|_| Some(Uuid::nil()));
            assert!(body(&missing, &fork).get("prompt_cache_key").is_none());
            let mut mixed = fork.clone();
            mixed.messages.push(root.messages[0].clone());
            let never = provider().with_cache_group(|_| panic!("invalid session reached lookup"));
            assert!(body(&never, &mixed).get("prompt_cache_key").is_none());
            let untrusted = client("custom", base, KEY)
                .with_cache_workspace(cache_root())
                .with_cache_group(|_| panic!("unverified endpoint reached lookup"));
            assert!(body(&untrusted, &fork).get("prompt_cache_key").is_none());
        }
    }

    #[test]
    fn openrouter_affinity_adds_only_an_opaque_hint_and_masks_error_echoes() {
        let req = request(MODEL);
        let original = client("openrouter", ROUTER, KEY)
            .prepare(&req, false)
            .unwrap()
            .2;
        assert!(original.get("prompt_cache_key").is_none());
        let (_, protocol, mut body) = scoped_client().prepare(&req, false).unwrap();
        assert!(matches!(
            protocol.private_history(&body),
            Some(PrivateHistory::OpenRouter)
        ));
        let key = body
            .as_object_mut()
            .unwrap()
            .remove("prompt_cache_key")
            .unwrap();
        let key = key.as_str().unwrap();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!key.contains(&req.messages[0].session_id.simple().to_string()));
        assert!(!key.contains(KEY));
        assert!(!key.contains("project-one"));
        assert_eq!(body, original);
        let echo = json!({"error":{"message":format!("Rejected request {key}")}});
        let note = crate::openai_compat::responses_request::private_error(
            PrivateHistory::OpenRouter,
            400,
            &echo.to_string(),
            true,
        );
        assert!(!note.contains(key));
    }

    #[test]
    fn openrouter_affinity_survives_retries_tools_compaction_and_reopen() {
        let mut req = request(MODEL);
        let provider = scoped_client();
        let key = provider.prepare(&req, false).unwrap().2["prompt_cache_key"].clone();
        assert!(key.is_string());
        for endpoint in [
            ROUTER.to_owned(),
            format!("{ROUTER}/"),
            format!("{ROUTER}/chat/completions/"),
        ] {
            let reopened = client("openrouter", &endpoint, KEY).with_cache_workspace(cache_root());
            assert_eq!(
                reopened.prepare(&req, false).unwrap().2["prompt_cache_key"],
                key
            );
        }
        req.messages.push(message(
            2,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "call-A",
                "read",
                json!({"path":"lib.rs"}),
            )],
        ));
        req.messages.push(message(
            3,
            Role::Tool,
            vec![MessagePart::tool_result(
                "call-A", "read", "snippet", false, false,
            )],
        ));
        req.max_tokens /= 2;
        assert_eq!(
            provider.prepare(&req, false).unwrap().2["prompt_cache_key"],
            key
        );
        req.system_prompt = "Updated workspace instructions".into();
        req.messages = vec![message(
            4,
            Role::User,
            vec![MessagePart::compaction("Summary", Uuid::from_u128(3))],
        )];
        assert_eq!(
            scoped_client().prepare(&req, false).unwrap().2["prompt_cache_key"],
            key
        );
    }

    #[test]
    fn openrouter_affinity_rotates_on_workspace_moves_credentials_models_and_sessions() {
        let mut req = request(MODEL);
        let read = |provider: &OpenAiCompatProvider, req: &CompletionRequest| {
            provider.prepare(req, false).unwrap().2["prompt_cache_key"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let provider = scoped_client();
        let key = read(&provider, &req);
        let moved =
            scoped_client().with_cache_workspace(&cache_root().with_file_name("project-two"));
        let rotated = client("openrouter", ROUTER, "rotated").with_cache_workspace(cache_root());
        assert_ne!(read(&moved, &req), key);
        assert_ne!(read(&rotated, &req), key);
        assert_ne!(read(&provider, &request("openai/gpt-6.3-astra")), key);
        assert_ne!(
            read(&provider, &request("meta/muse-ember-1.1:free")),
            read(&provider, &request("meta/muse-ember-1.1"))
        );
        req.messages[0].session_id = Uuid::from_u128(91);
        assert_ne!(read(&provider, &req), key);
    }

    #[test]
    fn openrouter_affinity_requires_a_fixed_route_and_stable_private_scope() {
        let req = request(MODEL);
        let absent = |provider: &OpenAiCompatProvider, req: &CompletionRequest| {
            let (_, _, body) = provider.prepare(req, false).unwrap();
            assert!(body.get("prompt_cache_key").is_none());
            assert!(body.get("session_id").is_none());
        };
        for (id, url) in [
            ("custom", ROUTER),
            ("openrouter", "http://openrouter.ai/api/v1"),
            ("openrouter", "https://openrouter.ai.invalid/api/v1"),
            ("openrouter", "https://openrouter.ai:8443/api/v1"),
            ("openrouter", "https://openrouter.ai/api/v1?test"),
            ("openrouter", "https://openrouter.ai/api/v1//"),
            ("openrouter", "https://openrouter.ai/api/v1/proxy"),
            ("openrouter", "https://openrouter.ai/api/v1/responses"),
            ("openai", "https://api.openai.com/v1"),
        ] {
            absent(
                &client(id, url, KEY).with_cache_workspace(cache_root()),
                &req,
            );
        }
        for credential in ["", "  ", "public", " PUBLIC "] {
            absent(
                &client("openrouter", ROUTER, credential).with_cache_workspace(cache_root()),
                &req,
            );
        }
        for model in [
            "openrouter/free",
            "openrouter/auto",
            "openrouter/pareto",
            "~z-ai/glm-latest:free",
            "vendor/alias-latest",
            "vendor/latest",
            "model",
            "/missing",
            "vendor/",
            "a/b/c",
            "vendor/model:online",
            "vendor/model:free:free",
            "@preset/route",
            "vendor/model\n",
        ] {
            absent(&scoped_client(), &request(model));
        }
        absent(&client("openrouter", ROUTER, KEY), &req);
        for path in ["", ".", "relative/subdir"] {
            absent(
                &scoped_client().with_cache_workspace(std::path::Path::new(path)),
                &req,
            );
        }
        absent(
            &scoped_client().with_cache_workspace(&cache_root().join("../other")),
            &req,
        );
        let mut unbound = req.clone();
        unbound.messages[0].session_id = Uuid::nil();
        absent(&scoped_client(), &unbound);
        unbound.messages[0].session_id = Uuid::from_u128(91);
        unbound
            .messages
            .push(message(2, Role::User, vec![MessagePart::text("Next")]));
        absent(&scoped_client(), &unbound);
        unbound.messages.clear();
        absent(&scoped_client(), &unbound);
    }

    #[test]
    fn gateway_output_caps_and_efforts_use_the_selected_chat_protocol() {
        use ReasoningEffort::{High, Max, Minimal};
        let fireworks = "https://api.fireworks.ai/inference/v1";
        for (id, endpoint, model, cap, effort) in [
            ("openrouter", ROUTER, "openrouter/free", 8_000, None),
            (
                "openrouter",
                ROUTER,
                "z-ai/glm-5.3:free",
                131_072,
                Some(High),
            ),
            (
                "openrouter",
                ROUTER,
                "deepseek/deepseek-v4.1-flash-1214",
                256_000,
                Some(Max),
            ),
            (
                "fireworks",
                fireworks,
                "accounts/fireworks/models/inkling-2-small",
                256_000,
                Some(Minimal),
            ),
        ] {
            let mut req = request(model);
            req.reasoning_effort = effort;
            req.max_tokens = cap;
            let (url, _, body) = client(id, endpoint, KEY).prepare(&req, false).unwrap();
            assert_eq!(url, format!("{endpoint}/chat/completions"));
            assert_eq!(body["model"], model);
            assert_eq!(body["max_tokens"], cap);
            assert!(body.get("max_completion_tokens").is_none());
            if id == "openrouter" {
                assert_eq!(
                    body.get("reasoning").cloned(),
                    effort.map(|e| json!({"effort":e}))
                );
                assert!(body.get("reasoning_effort").is_none());
            } else {
                assert_eq!(body["reasoning_effort"], "minimal");
                assert!(body.get("reasoning").is_none());
            }
        }
    }

    #[test]
    fn openrouter_uses_nested_effort_only_for_direct_chat() {
        for endpoint in [ROUTER.to_owned(), format!("{ROUTER}/chat/completions/")] {
            let provider = client("openrouter", &endpoint, KEY);
            for effort in [
                None,
                Some(ReasoningEffort::Minimal),
                Some(ReasoningEffort::Max),
            ] {
                let mut req = request(MODEL);
                req.reasoning_effort = effort;
                let (url, protocol, body) = provider.prepare(&req, false).unwrap();
                assert_eq!(url, format!("{ROUTER}/chat/completions"));
                assert!(matches!(protocol, Protocol::OpenRouter(_)));
                assert_eq!(body["stream_options"]["include_usage"], true);
                assert_eq!(body["stream"], true);
                assert!(body.get("reasoning_effort").is_none());
                assert_eq!(
                    body.get("reasoning").cloned(),
                    effort.map(|value| json!({"effort":value}))
                );
            }
        }
        for (id, url) in [
            ("custom", ROUTER),
            ("openrouter", "http://openrouter.ai/api/v1"),
            ("openrouter", "https://openrouter.ai.invalid/api/v1"),
            ("openrouter", "https://openrouter.ai/api/v1/mine"),
            ("openrouter", "https://openrouter.ai:444/api/v1"),
        ] {
            let (_, protocol, body) = client(id, url, KEY)
                .prepare(&request(MODEL), false)
                .unwrap();
            assert!(matches!(protocol, Protocol::Chat));
            assert_eq!(body["reasoning_effort"], "max");
            assert!(body.get("reasoning").is_none());
        }
        let (_, protocol, body) = client("openrouter", &format!("{ROUTER}/responses/"), KEY)
            .prepare(&request(MODEL), false)
            .unwrap();
        assert!(matches!(protocol, Protocol::Responses { .. }));
        assert_eq!(body["reasoning"]["summary"], "auto");
        assert!(body.get("messages").is_none());
    }

    fn router_history(deltas: Vec<Value>) -> CompletionRequest {
        let mut req = request(MODEL);
        let mut state = stream(&client("openrouter", ROUTER, KEY), &req);
        for delta in deltas {
            state.handle_json(&json!({"choices":[{"delta":delta}]}));
        }
        state.handle_json(&json!({"choices":[{
            "delta":{"content":"Answer.","tool_calls":[
                {"index":0,"id":"call_A","function":{"name":"read","arguments":"{}"}}
            ]},
            "finish_reason":"tool_calls"
        }]}));
        state.finalize_on_eof();
        assert!(!format!("{:?}", state.queue).contains("PRIVATE"));
        let mut parts = Vec::new();
        for item in state.queue {
            match item.unwrap() {
                StreamChunk::ProviderReplay(record) => {
                    parts.push(MessagePart::ProviderReplay(record))
                }
                StreamChunk::ReasoningDelta(text) => match parts.last_mut() {
                    Some(MessagePart::Reasoning { text: prior, .. }) => prior.push_str(&text),
                    _ => parts.push(MessagePart::reasoning(text, None)),
                },
                StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
                StreamChunk::ToolCallStart { call_id, name } => {
                    parts.push(MessagePart::tool_call(call_id, name, json!({})))
                }
                StreamChunk::ToolCallArgsDelta { delta, .. } => assert_eq!(delta, "{}"),
                StreamChunk::Done { stop_reason } => assert_eq!(stop_reason, "tool_calls"),
                _ => panic!("unexpected output"),
            }
        }
        let assistant = message(2, Role::Assistant, parts);
        let public = serde_json::to_string(&assistant.public_parts().collect::<Vec<_>>()).unwrap();
        assert!(!public.contains("PRIVATE") && !public.contains("duplicate"));
        let saved = serde_json::to_string(&assistant).unwrap();
        assert!(!saved.contains(KEY));
        req.messages.push(serde_json::from_str(&saved).unwrap());
        req
    }

    fn structured() -> CompletionRequest {
        router_history(vec![
            json!({"reasoning_details":[
                {"type":"reasoning.text","text":"Caf","index":0,"signature":null,"id":"PRIVATE-id","format":"PRIVATE-format"}
            ], "reasoning":"duplicate"}),
            json!({"reasoning_details":[{"type":"reasoning.text","text":"é","index":0}]}),
            json!({"reasoning_details":[
                {"type":"reasoning.text","signature":"PRIVATE-signature","index":0},
                {"type":"reasoning.summary","summary":" summary","index":1,"id":null},
                {"type":"reasoning.encrypted","data":"PRIVATE-encrypted","index":2}
            ]}),
        ])
    }

    #[test]
    fn openrouter_signed_stream_merges_fragments_and_hides_opaque_details() {
        let req = structured();
        let (_, protocol, body) = client("openrouter", ROUTER, KEY)
            .prepare(&req, false)
            .unwrap();
        assert!(matches!(
            protocol.private_history(&body),
            Some(PrivateHistory::OpenRouter)
        ));
        let assistant = &body["messages"][2];
        assert_eq!(assistant["content"], "Answer.");
        assert_eq!(assistant["tool_calls"][0]["id"], "call_A");
        assert!(assistant.get("reasoning_content").is_none());
        assert_eq!(assistant["reasoning"], "Café summary");
        assert_eq!(
            assistant["reasoning_details"],
            json!([
                {"type":"reasoning.text","text":"Café","index":0,"signature":"PRIVATE-signature","id":"PRIVATE-id","format":"PRIVATE-format"},
                {"type":"reasoning.summary","summary":" summary","index":1,"id":null},
                {"type":"reasoning.encrypted","data":"PRIVATE-encrypted","index":2}
            ])
        );
        let Some(MessagePart::ProviderReplay(record)) = req.messages[1].parts.last() else {
            panic!()
        };
        assert!(!record.data.to_string().contains("Café"));
        assert!(!record.data.to_string().contains("Answer."));
    }

    #[test]
    fn openrouter_late_signatures_bind_only_to_already_visible_scalar_ranges() {
        let mut frames = vec![
            json!({"reasoning":"Caf"}),
            json!({"reasoning":"é 🥭"}),
            json!({"reasoning_details":[{"type":"reasoning.text","index":0,"text":"Café "}]}),
            json!({"reasoning_details":[{"type":"reasoning.text","index":0,"text":"🥭","signature":"PRIVATE-proof"}]}),
        ];
        let req = router_history(frames.clone());
        let provider = client("openrouter", ROUTER, KEY);
        let (_, protocol, body) = provider.prepare(&req, false).unwrap();
        assert!(matches!(
            protocol.private_history(&body),
            Some(PrivateHistory::OpenRouter)
        ));
        let assistant = &body["messages"][2];
        assert_eq!(assistant["reasoning"], "Café 🥭");
        assert_eq!(
            assistant["reasoning_details"],
            json!([
                {"type":"reasoning.text","text":"Café 🥭","signature":"PRIVATE-proof","index":0}
            ])
        );
        let Some(MessagePart::ProviderReplay(record)) = req.messages[1].parts.last() else {
            panic!()
        };
        assert!(!record.data.to_string().contains("Café"));
        let (_, _, foreign) = client("test", ROUTER, KEY).prepare(&req, false).unwrap();
        assert!(!foreign.to_string().contains("Café") && !foreign.to_string().contains("PRIVATE"));

        // An unmatched suffix is neither visible fallback text nor a receipt.
        frames[3]["reasoning_details"][0]["text"] = json!("PRIVATE-suffix");
        let req = router_history(frames);
        let (_, protocol, body) = provider.prepare(&req, false).unwrap();
        assert!(protocol.private_history(&body).is_none());
        assert_eq!(body["messages"][2]["content"], "Answer.");
        assert!(!body.to_string().contains("PRIVATE"));
    }

    #[test]
    fn openrouter_drops_tampered_private_history_and_untrusted_routes_but_preserves_the_reply() {
        let req = structured();
        let check = |provider: OpenAiCompatProvider, request: &CompletionRequest| {
            let (_, protocol, body) = provider.prepare(request, false).unwrap();
            assert!(protocol.private_history(&body).is_none());
            let raw = body.to_string();
            assert!(raw.contains("Answer.") && raw.contains("call_A"));
            assert!(!raw.contains("PRIVATE") && !raw.contains("Café"));
            assert!(!raw.contains("reasoning_details") && !raw.contains("reasoning_content"));
        };
        for provider in [
            client("openrouter", ROUTER, "different"),
            client("openrouter", ROUTER, ""),
            client("openrouter", "https://proxy.invalid/v1", KEY),
            client("wrong", ROUTER, KEY),
            client("openrouter", &format!("{ROUTER}/responses"), KEY),
            client("opencode", OPENCODE, KEY),
        ] {
            check(provider, &req);
        }
        for case in 0..10 {
            let mut req = req.clone();
            match case {
                0 => req.model_id = "openai/gpt-6.3-astra".into(),
                1 => req.model_id = "openrouter/free".into(),
                2 => req.messages[0].parts[0] = MessagePart::text("Altered"),
                3 => req.messages[1].session_id = Uuid::from_u128(75),
                4 => req.messages[1].parts[1] = MessagePart::reasoning("Café changed", None),
                5 => req.messages[1].parts[3] = MessagePart::tool_call("call_A", "edit", json!({})),
                6 => {
                    req.messages[1].parts.pop();
                }
                7..=9 => {
                    let Some(MessagePart::ProviderReplay(record)) =
                        req.messages[1].parts.last_mut()
                    else {
                        panic!()
                    };
                    match case {
                        7 => record.data["blocks"][2]["data"] = "PRIVATE-edited".into(),
                        8 => record.data["blocks"][1]["summary"] = json!([4, 11]),
                        _ => record.data["blocks"][0]["signature"] = "PRIVATE-other".into(),
                    }
                }
                _ => unreachable!(),
            }
            check(client("openrouter", ROUTER, KEY), &req);
        }
    }

    #[test]
    fn openrouter_consecutive_steps_bind_each_record_to_the_correct_tool_exchange() {
        let provider = client("openrouter", ROUTER, KEY);
        let mut req = structured();
        req.messages.push(message(
            3,
            Role::Tool,
            vec![MessagePart::tool_result(
                "call_A",
                "read",
                "Original file",
                false,
                false,
            )],
        ));
        let mut state = stream(&provider, &req);
        state.handle_json(&json!({"choices":[{"delta":{
            "reasoning_details":[{"type":"reasoning.encrypted","data":"PRIVATE-second"}],
            "content":"Second answer."
        },"finish_reason":"stop"}]}));
        state.finalize_on_eof();
        let mut parts = Vec::new();
        for item in state.queue {
            match item.unwrap() {
                StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
                StreamChunk::ProviderReplay(record) => {
                    parts.push(MessagePart::ProviderReplay(record))
                }
                StreamChunk::Done { .. } => {}
                _ => panic!("unexpected chunk"),
            }
        }
        parts.push(MessagePart::step_meta(MODEL, 123, 8, 0, 0, 0.0));
        req.messages.push(message(4, Role::Assistant, parts));
        req.messages
            .push(message(5, Role::User, vec![MessagePart::text("Continue")]));
        let (_, _, body) = provider.prepare(&req, false).unwrap();
        let rows = &body["messages"];
        assert_eq!(rows[2]["reasoning_details"][2]["data"], "PRIVATE-encrypted");
        assert_eq!(rows[2]["tool_calls"][0]["id"], rows[3]["tool_call_id"]);
        assert_eq!(rows[4]["reasoning_details"][0]["data"], "PRIVATE-second");
        assert_eq!(rows[5]["content"], "Continue");

        req.messages[2].parts[0] =
            MessagePart::tool_result("call_A", "read", "Edited file", false, false);
        let (_, _, body) = provider.prepare(&req, false).unwrap();
        let rows = &body["messages"];
        assert_eq!(rows[2]["reasoning_details"][2]["data"], "PRIVATE-encrypted");
        assert_eq!(rows[3]["content"], "Edited file");
        assert_eq!(rows[4]["content"], "Second answer.");
        assert!(rows[4].get("reasoning_details").is_none());
        assert!(!body.to_string().contains("PRIVATE-second"));
    }

    #[test]
    fn openrouter_scalar_encrypted_and_unknown_dialects_stay_distinct() {
        let provider = client("openrouter", ROUTER, KEY);
        let plain = router_history(vec![json!({"reasoning":"Plain."})]);
        let (_, _, body) = provider.prepare(&plain, false).unwrap();
        let assistant = &body["messages"][2];
        assert_eq!(assistant["reasoning"], "Plain.");
        assert!(assistant.get("reasoning_details").is_none());

        let encrypted = json!([
            {"type":"reasoning.encrypted","data":"PRIVATE-a","index":1},
            {"type":"reasoning.encrypted","data":"PRIVATE-b","index":2}
        ]);
        let hidden = router_history(vec![json!({"reasoning_details":encrypted})]);
        let (_, _, body) = provider.prepare(&hidden, false).unwrap();
        let assistant = &body["messages"][2];
        assert_eq!(assistant["reasoning_details"], encrypted);
        assert!(assistant.get("reasoning").is_none());

        for detail in [
            json!({"type":"reasoning.encrypted","data":23}),
            json!({"type":"reasoning.encrypted","data":"PRIVATE-data","role":"system"}),
            json!({"type":"reasoning.text","index":-1,"text":"visible"}),
            json!({"type":"future","text":"PRIVATE-future"}),
        ] {
            let req = router_history(vec![json!({"reasoning_details":[detail]})]);
            let (_, protocol, body) = provider.prepare(&req, false).unwrap();
            assert!(protocol.private_history(&body).is_none());
            assert_eq!(body["messages"][2]["content"], "Answer.");
            assert!(!body.to_string().contains("PRIVATE"));
        }
    }

    #[test]
    fn openrouter_failure_does_not_authorize_partial_replay_or_echo_descriptors() {
        let provider = client("openrouter", ROUTER, KEY);
        for reason in ["length", "network_error", "sensitive"] {
            let mut state = stream(&provider, &request(MODEL));
            state.handle_json(&json!({"choices":[{"delta":{
                "reasoning_details":[{"type":"reasoning.encrypted","data":"PRIVATE-data"}]
            },"finish_reason":reason}]}));
            state.finalize_on_eof();
            assert!(!state
                .queue
                .iter()
                .any(|item| matches!(item, Ok(StreamChunk::ProviderReplay(_)))));
        }
        let mut state = stream(&provider, &request(MODEL));
        state.handle_event("error", r#"{"error":{"message":"PRIVATE-descriptor"}}"#);
        assert!(
            matches!(state.queue.pop_front(), Some(Err(ProviderError::Stream{message})) if !message.contains("PRIVATE"))
        );
    }
}
