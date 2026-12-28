//! Exercise the real Chat decoder and dispatch loop without sending requests.
use super::*;
use opencode_core::agent::{
    AgentError, AgentRunner, AgentRunnerConfig, InMemoryMessageStore, MessageStore,
};
use opencode_core::{
    ModelSpec, PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const ROUTER: &str = "https://openrouter.ai/api/v1";

fn stream(id: &str, base: &str, sse: &str) -> ResponseState {
    let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: base.into(),
        api_key: "fixture-key".into(),
    })
    .with_provider_id(id);
    let protocol = provider.protocol(&provider.endpoint(), "test/model");
    let mut state = ResponseState::new(
        Box::pin(futures::stream::iter([Ok(sse.as_bytes().to_vec())])),
        "fixture-key".into(),
    );
    state.configure(&provider, protocol);
    state
}

enum ToolStream {
    Confirmed,
    MalformedJsonWithStop,
    MissingFinish,
    CorruptEnvelope,
    MalformedContinuation,
    DifferentChoice,
    MultipleChoices,
    ChoiceError,
    DeltaError,
    Paused,
    NativePause,
    NativeRejected(Value),
    NativeTrailer(Value),
    NativeEarly,
}

#[async_trait]
impl Provider for ToolStream {
    fn name(&self) -> &str {
        "openrouter"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        if request
            .messages
            .iter()
            .any(|message| message.role == Role::Tool)
        {
            return Ok(Box::pin(futures::stream::iter([
                Ok(StreamChunk::TextDelta("done".into())),
                Ok(StreamChunk::Done {
                    stop_reason: "stop".into(),
                }),
            ])));
        }
        let mut start = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"id":"call_1","function":{"name":"record","arguments":"{\"n\":"}
        }]}}]});
        let mut calls = vec![json!({"index":0,"function":{"arguments":"1}"}})];
        if matches!(self, Self::MalformedContinuation) {
            // If ignored, the previous fragments already form valid JSON.
            calls.push(json!({"index":0,"function":{"arguments":{"n":2}}}));
        }
        let reason = (!matches!(self, Self::MissingFinish)).then_some("tool_calls");
        let mut end = json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":reason}]});
        match self {
            Self::MalformedJsonWithStop => {
                end["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] = json!("bad");
                end["choices"][0]["finish_reason"] = json!("stop");
            }
            Self::DifferentChoice => end["choices"][0]["index"] = json!(1),
            Self::MultipleChoices => end["choices"]
                .as_array_mut()
                .unwrap()
                .push(json!({"index":1,"delta":{}})),
            Self::ChoiceError => {
                end["choices"][0]["error"] = json!({"message":"hidden-stream-detail"})
            }
            Self::DeltaError => end["choices"][0]["delta"]["error"] = json!("hidden-stream-detail"),
            Self::Paused => end["choices"][0]["finish_reason"] = json!("pause_turn"),
            Self::NativePause => end["choices"][0]["native_finish_reason"] = json!("pause_turn"),
            Self::NativeRejected(reason) => {
                end["choices"][0]["native_finish_reason"] = reason.clone()
            }
            Self::NativeTrailer(_) => end["choices"][0]["native_finish_reason"] = json!("tool_use"),
            Self::NativeEarly => start["choices"][0]["native_finish_reason"] = json!("STOP"),
            _ => {}
        }
        let mut usage =
            json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":7,"cost":0.125}});
        if let Self::NativeTrailer(reason) = self {
            usage["choices"] = json!([{"index":0, "delta":{}, "finish_reason":"tool_calls", "native_finish_reason":reason}]);
        }
        let middle = if matches!(self, Self::CorruptEnvelope) {
            "data: [\"hidden-stream-detail\"]\n\n"
        } else {
            ""
        };
        let proof = json!({"choices":[{"delta":{"reasoning_details":[
            {"type":"reasoning.encrypted","data":"hidden-stream-detail","index":0}
        ]}}]});
        let sse = format!(
            "data: {proof}\n\ndata: {start}\n\n{middle}data: {end}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
        );
        let client = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: ROUTER.into(),
            api_key: "fixture-key".into(),
        })
        .with_provider_id(self.name());
        let (_, protocol, _) = client.prepare(&request, false)?;
        let mut state = ResponseState::new(
            Box::pin(futures::stream::iter([Ok(sse.into_bytes())])),
            "fixture-key".into(),
        );
        state.configure(&client, protocol);
        state.tools_requested = true;
        Ok(Box::pin(futures::stream::unfold(
            state,
            |mut state| async move {
                let item = state.next_item().await?;
                Some((item, state))
            },
        )))
    }
}

#[derive(Default)]
struct Recorder(AtomicUsize);

#[async_trait]
impl Tool for Recorder {
    fn name(&self) -> &str {
        "record"
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "record",
            "Test counter",
            json!({"type":"object","properties":{"n":{"type":"integer"}}}),
        )
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        assert_eq!(args, json!({"n":1}));
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::text("recorded"))
    }
}

fn model() -> ModelSpec {
    ModelSpec {
        id: "test/model".into(),
        provider: "openrouter".into(),
        context_window: 200_000,
        max_input: None,
        max_output: 4096,
        supports_thinking: false,
        reasoning_efforts: None,
        retired_replacement: None,
        input_media: None,
        supports_tools: None,
        release: None,
        edit_tools: None,
        supports_caching: false,
        input_cost_per_mtok: 1.0,
        output_cost_per_mtok: 1.0,
    }
}

#[tokio::test]
async fn malformed_chat_arguments_with_stop_reach_the_runner_as_one_tool_error() {
    let session = Uuid::new_v4();
    let store = Arc::new(InMemoryMessageStore::new());
    let recorder = Arc::new(Recorder::default());
    let runner = AgentRunner::new(
        AgentRunnerConfig::new(
            session,
            Arc::new(ToolStream::MalformedJsonWithStop),
            model(),
            "test",
            store.clone(),
        )
        .with_tools(vec![recorder.clone()])
        .with_max_steps_per_turn(2),
    );

    let outcome = runner.run_turn("record").await.unwrap();
    assert_eq!(recorder.0.load(Ordering::SeqCst), 0);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("done"));
    let messages = store.load_messages(session).unwrap();
    let parts = || messages.iter().flat_map(|m| &m.parts);
    let errors: Vec<_> = parts()
        .filter(|part| matches!(part, MessagePart::ToolResult { .. }))
        .collect();
    assert!(matches!(errors.as_slice(), [MessagePart::ToolResult{
        call_id, name, is_error:true, cancelled:false, output, ..
    }] if call_id == "call_1" && name == "record" && output.starts_with("Invalid arguments: ")));
    assert!(parts().any(|part| matches!(part, MessagePart::ToolCall {
        call_id, arguments: Value::Null, ..
    } if call_id == "call_1")));
    assert_eq!(
        parts()
            .filter(|part| matches!(
                part,
                MessagePart::StepMeta {
                    input_tokens: 9,
                    output_tokens: 7,
                    cost_usd: 0.125,
                    ..
                }
            ))
            .count(),
        1
    );
}

#[tokio::test]
async fn chat_done_sentinel_cannot_authorize_a_fragmented_tool_without_finish_reason() {
    for stream in [
        ToolStream::Confirmed,
        ToolStream::MissingFinish,
        ToolStream::CorruptEnvelope,
        ToolStream::MalformedContinuation,
        ToolStream::DifferentChoice,
        ToolStream::MultipleChoices,
        ToolStream::ChoiceError,
        ToolStream::DeltaError,
        ToolStream::Paused,
        ToolStream::NativePause,
        ToolStream::NativeRejected(json!("MAX_TOKENS")),
        ToolStream::NativeRejected(json!("SAFETY")),
        ToolStream::NativeRejected(json!("MALFORMED_FUNCTION_CALL")),
        ToolStream::NativeRejected(json!("hidden-stream-detail")),
        ToolStream::NativeRejected(json!("")),
        ToolStream::NativeRejected(json!({"private":"hidden-stream-detail"})),
        ToolStream::NativeRejected(json!(false)),
        ToolStream::NativeTrailer(json!("STOP")),
        ToolStream::NativeTrailer(json!("MAX_TOKENS")),
        ToolStream::NativeTrailer(json!(["hidden-stream-detail"])),
        ToolStream::NativeEarly,
    ] {
        let confirmed = matches!(stream, ToolStream::Confirmed);
        let recorder = Arc::new(Recorder::default());
        let session_id = Uuid::new_v4();
        let store = Arc::new(InMemoryMessageStore::new());
        let model = model();
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(session_id, Arc::new(stream), model, "test", store.clone())
                .with_tools(vec![recorder.clone()])
                .with_max_steps_per_turn(2),
        );
        let outcome = runner.run_turn("record").await;
        assert_eq!(recorder.0.load(Ordering::SeqCst), usize::from(confirmed));
        if confirmed {
            assert!(outcome.is_ok());
        } else {
            assert!(matches!(
                outcome,
                Err(AgentError::Provider(ProviderError::Stream { .. }))
            ));
        }
        let messages = store.load_messages(session_id).unwrap();
        assert!(!format!("{messages:?}").contains("hidden-stream-detail"));
        assert_eq!(
            messages
                .iter()
                .flat_map(|m| &m.parts)
                .filter(|p| matches!(p, MessagePart::ProviderReplay(_)))
                .count(),
            usize::from(confirmed),
        );
        assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
            part,
            MessagePart::StepMeta {
                input_tokens: 9,
                output_tokens: 7,
                cost_usd: 0.125,
                ..
            }
        )));
        assert!(messages.iter().flat_map(|m|&m.parts).any(|part| matches!(
            part, MessagePart::ToolResult {call_id,is_error,..} if call_id=="call_1" && *is_error!=confirmed
        )));
    }
}

#[tokio::test]
async fn chat_choice_errors_before_or_after_a_tool_fail_the_entire_step_but_keep_usage() {
    let call = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
        "index":0,"id":"call_1","function":{"name":"record","arguments":"{\"n\":1}"}
    }]},"finish_reason":"tool_calls"}]});
    let usage =
        json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":7,"cost":0.125}});
    for bad in [
        json!(["private"]),
        json!("private"),
        json!(true),
        json!(42),
        json!({"choices":[{"index":1}]}),
        json!({"choices":[{"index":"0"}]}),
        json!({"choices":[{"index":-1}]}),
        json!({"choices":[{},{}]}),
        json!({"choices":[{"index":0,"native_finish_reason":"tool_use"},{"index":1,"native_finish_reason":"MAX_TOKENS"}]}),
        json!({"choices":[{"native_finish_reason":{"private":true}}]}),
        json!({"choices":[{"native_finish_reason":"MAX_TOKENS"}]}),
        json!({"choices":[{"native_finish_reason":"private"}]}),
        json!({"choices":[null]}),
        json!({"choices":{"index":1}}),
        json!({"choices":[{"delta":"private"}]}),
        json!({"choices":[{"error":{"message":"private"},"delta":{"content":"private"}}]}),
        json!({"choices":[{"delta":{"error":"private","content":"private"}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"error":"private"}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"function":{"error":"private"}}]}}]}),
    ] {
        for (first, last) in [(&bad, &call), (&call, &bad)] {
            for (id, base) in [
                ("openrouter", ROUTER),
                ("custom", "https://example.invalid/v1"),
            ] {
                for tail in ["", "data: [DONE]\n\n"] {
                    let sse = format!("data: {first}\n\ndata: {last}\n\ndata: {usage}\n\n{tail}");
                    let mut state = stream(id, base, &sse);
                    state.tools_requested = true;
                    let mut items = Vec::new();
                    while let Some(item) = state.next_item().await {
                        items.push(item);
                    }
                    assert!(
                        matches!(items.last(), Some(Err(ProviderError::Stream { .. }))),
                        "{sse} {items:?}"
                    );
                    assert!(!format!("{items:?}").contains("private"));
                    assert!(!items.iter().any(|item| matches!(
                        item,
                        Ok(StreamChunk::Done { .. } | StreamChunk::ProviderReplay(_))
                    )));
                    assert!(items.iter().any(|item| matches!(item, Ok(StreamChunk::Usage(u)) if u.input_tokens == 9 && u.output_tokens == 7)));
                    if id == "openrouter" {
                        assert!(items.contains(&Ok(StreamChunk::ProviderCharge { usd: 0.125 })));
                    }
                    if first == &bad {
                        assert!(!items
                            .iter()
                            .any(|item| matches!(item, Ok(StreamChunk::ToolCallStart { .. }))));
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn chat_native_finish_allows_consistent_usage_trailers_and_normalized_limits() {
    for (finish, native) in [
        ("stop", "end_turn"),
        ("stop", "pause_turn"),
        ("tool_calls", "STOP"),
        ("tool_calls", "tool_use"),
        ("tool_calls", "tool_calls"),
        ("length", "MAX_TOKENS"),
        ("content_filter", "SAFETY"),
        ("refusal", "refusal"),
    ] {
        let delta = if finish == "tool_calls" {
            json!({"tool_calls":[{"index":0,"id":"call_1","function":{"name":"record","arguments":"{}"}}]})
        } else {
            json!({"content":"answer"})
        };
        let start = json!({"choices":[{"delta":delta,"native_finish_reason":null}]});
        let end =
            json!({"choices":[{"delta":{},"finish_reason":finish,"native_finish_reason":native}]});
        let usage = json!({"choices":[{"delta":{},"finish_reason":finish,"native_finish_reason":native}],
            "usage":{"prompt_tokens":9,"completion_tokens":7,"cost":0.125}});
        for tail in ["", "data: [DONE]\n\n"] {
            let mut state = stream(
                "openrouter",
                ROUTER,
                &format!("data: {start}\n\ndata: {end}\n\ndata: {usage}\n\n{tail}"),
            );
            if finish == "tool_calls" {
                assert!(matches!(
                    state.next_item().await,
                    Some(Ok(StreamChunk::ToolCallStart { .. }))
                ));
                assert!(matches!(
                    state.next_item().await,
                    Some(Ok(StreamChunk::ToolCallArgsDelta { .. }))
                ));
            } else {
                assert_eq!(
                    state.next_item().await,
                    Some(Ok(StreamChunk::TextDelta("answer".into())))
                );
            }
            assert_eq!(
                state.next_item().await,
                Some(Ok(StreamChunk::ProviderCharge { usd: 0.125 }))
            );
            assert!(
                matches!(state.next_item().await, Some(Ok(StreamChunk::Usage(u))) if u.input_tokens == 9 && u.output_tokens == 7)
            );
            assert_eq!(
                state.next_item().await,
                Some(Ok(StreamChunk::Done {
                    stop_reason: finish.into()
                }))
            );
            assert!(state.next_item().await.is_none());
        }
    }
}

#[test]
fn mistral_http_diagnostics_use_only_exact_direct_routes() {
    for (id, url, direct) in [
        ("mistral", "https://api.mistral.ai/v1", true),
        (
            "mistral",
            "https://api.mistral.ai/v1/chat/completions/",
            true,
        ),
        ("mistral", "https://api.mistral.ai.invalid/v1", false),
        ("mistral", "https://api.mistral.ai/v1//", false),
        ("alias", "https://api.mistral.ai/v1", false),
    ] {
        let api = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: url.into(),
            api_key: "fixture-key".into(),
        })
        .with_provider_id(id);
        let scope = api.mistral_privacy();
        assert_eq!(matches!(scope, Some(PrivateHistory::Mistral)), direct);
        if let Some(scope) = scope {
            for status in [400, 401, 429, 500] {
                let detail = responses_request::private_error(
                    scope,
                    status,
                    r#"{"error":{"message":"private-marker"}}"#,
                    true,
                );
                assert!(!detail.contains("private-marker"));
            }
        }
    }
}

#[tokio::test]
async fn direct_mistral_errors_never_echo_provider_text_on_any_model() {
    let api = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: "https://api.mistral.ai/v1".into(),
        api_key: "fixture-key".into(),
    })
    .with_provider_id("mistral");
    for model in ["mistral-large-4", "mistral-medium-2604", "test/model"] {
        for sse in [
            "data: {\"error\":\"private-marker\"}\n\n",
            "event: error\ndata: private-marker\n\n",
            "data: {\"error\":{\"message\":\"private-marker\"}}\n\n",
        ] {
            let mut state = ResponseState::new(
                Box::pin(futures::stream::iter([Ok(sse.as_bytes().to_vec())])),
                "fixture-key".into(),
            );
            state.configure(&api, api.protocol(&api.endpoint(), model));
            let error = state.next_item().await.unwrap().unwrap_err();
            assert!(!error.to_string().contains("private-marker"), "{model}");
            assert!(!error.is_retryable());
            assert!(state.next_item().await.is_none());
        }
    }
}

#[tokio::test]
async fn null_chat_events_and_unknown_objects_remain_compatible() {
    for (id, base, registered) in [
        ("mistral", "https://api.mistral.ai/v1", true),
        ("custom", "https://example.invalid/v1", true),
        ("custom", "https://example.invalid/v1", false),
    ] {
        let extension = if registered {
            ""
        } else {
            "data: []\n\ndata: false\n\n"
        };
        let reply =
            json!({"error":null,"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]});
        let sse = format!(
            "data: null\n\n{extension}data: {{\"future\":true}}\n\ndata: {reply}\n\ndata: [DONE]\n\n"
        );
        let mut state = stream(id, base, &sse);
        state.tools_requested = registered;
        assert_eq!(
            state.next_item().await,
            Some(Ok(StreamChunk::TextDelta("ok".into())))
        );
        assert_eq!(
            state.next_item().await,
            Some(Ok(StreamChunk::Done {
                stop_reason: "stop".into()
            }))
        );
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn chat_error_envelopes_do_not_echo_nested_choice_details() {
    let frame = json!({
        "error":{},
        "choices":[{"index":0,"delta":{"error":"hidden-stream-detail"}}],
        "usage":{"prompt_tokens":9,"completion_tokens":7}
    });
    for prefix in ["", "event: error\n"] {
        let mut state = stream(
            "custom",
            "https://example.invalid/v1",
            &format!("{prefix}data: {frame}\n\n"),
        );
        assert!(
            matches!(state.next_item().await, Some(Ok(StreamChunk::Usage(u)))
            if u.input_tokens == 9 && u.output_tokens == 7)
        );
        assert!(
            matches!(state.next_item().await, Some(Err(ProviderError::Stream { message }))
            if !message.contains("hidden-stream-detail"))
        );
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn chat_single_choice_accepts_sparse_indices_finish_aliases_and_usage_trailers() {
    for reason in [
        "stop",
        "end",
        "tool_calls",
        "tool-calls",
        "function_call",
        "tool_use",
    ] {
        let start = json!({"choices":[{"index":null,"delta":{"tool_calls":[{
            "id":"call_1","function":{"name":"record","arguments":"{}"}
        }]}}]});
        let end = json!({"choices":[{"delta":null,"error":null,"finish_reason":reason}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":7}});
        let mut state = stream(
            "openrouter",
            ROUTER,
            &format!("data: {start}\n\ndata: {end}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
        );
        assert!(matches!(
            state.next_item().await,
            Some(Ok(StreamChunk::ToolCallStart { .. }))
        ));
        assert!(matches!(
            state.next_item().await,
            Some(Ok(StreamChunk::ToolCallArgsDelta { .. }))
        ));
        assert!(
            matches!(state.next_item().await, Some(Ok(StreamChunk::Usage(u))) if u.input_tokens == 9 && u.output_tokens == 7)
        );
        assert_eq!(
            state.next_item().await,
            Some(Ok(StreamChunk::Done {
                stop_reason: reason.into()
            }))
        );
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn direct_chat_preserves_usage_and_rejects_missing_blank_or_untrusted_finishes() {
    for (id, base) in [
        ("openai", "https://api.openai.com/v1"),
        ("opencode", "https://opencode.ai/inference/openai/v1"),
        (
            "google",
            "https://generativelanguage.googleapis.com/v1beta/openai/",
        ),
        ("openrouter", ROUTER),
        ("meta", "https://api.meta.ai/v1"),
        ("deepseek", "https://api.deepseek.com/v1/chat/completions"),
        ("deepseek", "https://api.deepseek.com"),
        ("xai", "https://api.x.ai/v1/"),
        ("xai", "https://api.grok.com/v1/chat/completions/"),
        ("groq", "https://api.groq.com/openai/v1"),
        ("mistral", "https://api.mistral.ai/v1"),
        ("togetherai", "https://api.together.ai/v1"),
        ("fireworks", "https://api.fireworks.ai/inference/v1"),
        ("cerebras", "https://api.cerebras.ai/v1"),
        ("vercel", "https://ai-gateway.vercel.sh/v1"),
    ] {
        for choice in [
            json!({"delta":{"content":"answer"}}),
            json!({"delta":{"content":"answer"},"finish_reason":"  "}),
            json!({"delta":{"content":"answer"},"finish_reason":null,"native_finish_reason":"tool_calls"}),
        ] {
            let data = json!({"choices":[choice]});
            let usage = json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":3}});
            let mut state = stream(
                id,
                base,
                &format!("data: {data}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
            );
            assert_eq!(
                state.next_item().await,
                Some(Ok(StreamChunk::TextDelta("answer".into())))
            );
            assert!(
                matches!(state.next_item().await,Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==12 && u.output_tokens==3)
            );
            assert!(
                matches!(state.next_item().await,Some(Err(ProviderError::Stream{message})) if message.contains("without a finish reason")),
                "{id}"
            );
            assert!(state.next_item().await.is_none());
        }
    }
}

#[tokio::test]
async fn chat_explicit_finishes_work_at_eof_and_custom_sentinel_behavior_is_unchanged() {
    for reason in ["stop", "end", "length", "content_filter", "pause_turn"] {
        for tail in ["", "data: [DONE]\n\n"] {
            let data = json!({"choices":[{"delta":{"content":"answer"},"finish_reason":reason}]});
            let mut direct = stream("openrouter", ROUTER, &format!("data: {data}\n\n{tail}"));
            assert_eq!(
                direct.next_item().await,
                Some(Ok(StreamChunk::TextDelta("answer".into())))
            );
            assert_eq!(
                direct.next_item().await,
                Some(Ok(StreamChunk::Done {
                    stop_reason: reason.into()
                }))
            );
            assert!(direct.next_item().await.is_none());
        }
    }
    for (id, base) in [
        ("alias", ROUTER),
        ("openrouter", "https://openrouter.ai.invalid/api/v1"),
        ("openrouter", "https://openrouter.ai/api/v1//"),
        ("opencode", "http://127.0.0.1:8080/v1"),
        ("xai", "https://api.x.ai/v1/extra"),
        (
            "google",
            "https://generativelanguage.googleapis.com/v1beta/openai?key=fake",
        ),
    ] {
        let data = json!({"choices":[{"delta":{"content":"answer"}}]});
        let mut custom = stream(id, base, &format!("data: {data}\n\ndata: [DONE]\n\n"));
        assert_eq!(
            custom.next_item().await,
            Some(Ok(StreamChunk::TextDelta("answer".into())))
        );
        assert_eq!(
            custom.next_item().await,
            Some(Ok(StreamChunk::Done {
                stop_reason: "stop".into()
            }))
        );
        assert!(custom.next_item().await.is_none());
    }
}

#[tokio::test]
async fn malformed_direct_chat_tool_fields_invalidate_the_whole_batch_and_keep_accounting() {
    for calls in [
        json!({"id":"private"}),
        json!([null]),
        json!([{"index":-1}]),
        json!([{"index":"private"}]),
        json!([{"id":{"raw":"private"}}]),
        json!([{"id":"   "}]),
        json!([{"function":"private"}]),
        json!([{"function":{"name":["private"]}}]),
        json!([{"function":{"name":"   "}}]),
        json!([{"function":{"arguments":{"raw":"private"}}}]),
        json!([{"function":{"arguments":[]}}]),
        json!([
            {"index":0,"id":"valid","function":{"name":"read","arguments":"{}"}},
            {"index":1,"id":"bad","function":{"name":"read","arguments":false}},
        ]),
    ] {
        let data = json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]});
        let late = json!({"choices":[{"delta":{"content":"private"}}]});
        let usage =
            json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":7,"cost":0.125}});
        for tail in ["", "data: [DONE]\n\n"] {
            let mut direct = stream(
                "openrouter",
                ROUTER,
                &format!("data: {data}\n\ndata: {late}\n\ndata: {usage}\n\n{tail}"),
            );
            assert_eq!(
                direct.next_item().await,
                Some(Ok(StreamChunk::ProviderCharge { usd: 0.125 }))
            );
            assert!(matches!(
                direct.next_item().await,
                Some(Ok(StreamChunk::Usage(usage))) if usage.input_tokens == 9 && usage.output_tokens == 7
            ));
            assert!(matches!(
                direct.next_item().await,
                Some(Err(ProviderError::Stream{message})) if message == "Chat provider sent a malformed tool call delta."
            ));
            assert!(direct.next_item().await.is_none());
        }
    }
}

#[tokio::test]
async fn sparse_nullable_parallel_chat_deltas_remain_compatible() {
    let mut sse = String::new();
    for calls in [
        Value::Null,
        json!([{"future_extension":{"raw":1}}]),
        json!([
            {"id":"a","function":{"name":"read","arguments":"{\"n\":"}},
            {"index":null,"id":"b","function":{"name":"read","arguments":"{\"m\":"}},
        ]),
        json!([{"id":null,"function":null}]),
        json!([{"id":"","function":{"name":"","arguments":null}}]),
        json!([{"function":{"name":null,"arguments":"2}"}}]),
        json!([{"id":"a","function":{"arguments":"1}"}}]),
    ] {
        let data = json!({"choices":[{"delta":{"tool_calls":calls}}]});
        sse.push_str(&format!("data: {data}\n\n"));
    }
    sse.push_str("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n");
    let mut direct = stream("groq", "https://api.groq.com/openai/v1", &sse);
    let start = |id: &str| StreamChunk::ToolCallStart {
        call_id: id.into(),
        name: "read".into(),
    };
    let part = |id: &str, text: &str| StreamChunk::ToolCallArgsDelta {
        call_id: id.into(),
        delta: text.into(),
    };
    for chunk in [
        start("a"),
        part("a", "{\"n\":"),
        start("b"),
        part("b", "{\"m\":"),
        part("b", "2}"),
        part("a", "1}"),
        StreamChunk::Done {
            stop_reason: "tool_calls".into(),
        },
    ] {
        assert_eq!(direct.next_item().await, Some(Ok(chunk)));
    }
    assert!(direct.next_item().await.is_none());
}

#[tokio::test]
async fn custom_chat_gateways_keep_their_tool_delta_extensions() {
    let data = json!({"choices":[{
        "delta":{"content":"answer","tool_calls":{"extension":true}},
        "finish_reason":"stop"
    }]});
    for (id, endpoint) in [
        ("alias", ROUTER),
        ("openrouter", "https://gateway.invalid/v1"),
        ("openrouter", "https://openrouter.ai/api/v1//"),
    ] {
        let mut custom = stream(id, endpoint, &format!("data: {data}\n\n"));
        assert_eq!(
            custom.next_item().await,
            Some(Ok(StreamChunk::TextDelta("answer".into())))
        );
        assert_eq!(
            custom.next_item().await,
            Some(Ok(StreamChunk::Done {
                stop_reason: "stop".into()
            }))
        );
        assert!(custom.next_item().await.is_none());
    }
}

#[tokio::test]
async fn direct_mistral_delivers_native_object_arguments_verbatim_as_json() {
    let arguments = json!({"city":"Paris","nested":[1,true,{"key":"value"}]});
    let event = json!({"choices":[{
        "delta":{"tool_calls":[{
            "index":0,"id":"Ab12Cd34E","function":{"name":"lookup","arguments":arguments}
        }]},
        "finish_reason":"tool_calls"
    }]});
    let sse = format!("data: {event}\n\n");
    let mut direct = stream("mistral", "https://api.mistral.ai/v1", &sse);
    assert_eq!(
        direct.next_item().await,
        Some(Ok(StreamChunk::ToolCallStart {
            call_id: "Ab12Cd34E".into(),
            name: "lookup".into()
        }))
    );
    let Some(Ok(StreamChunk::ToolCallArgsDelta { call_id, delta })) = direct.next_item().await
    else {
        panic!("expected a JSON fragment for native Mistral arguments");
    };
    assert_eq!(call_id, "Ab12Cd34E");
    assert_eq!(serde_json::from_str::<Value>(&delta).unwrap(), arguments);
    assert_eq!(
        direct.next_item().await,
        Some(Ok(StreamChunk::Done {
            stop_reason: "tool_calls".into()
        }))
    );
    assert!(direct.next_item().await.is_none());

    let mut alias = stream("alias", "https://api.mistral.ai/v1", &sse);
    assert!(matches!(
        alias.next_item().await,
        Some(Ok(StreamChunk::ToolCallStart { .. }))
    ));
    assert!(matches!(
        alias.next_item().await,
        Some(Ok(StreamChunk::Done { .. }))
    ));
    assert!(alias.next_item().await.is_none());
}

#[tokio::test]
async fn direct_endpoints_reject_a_second_header_reusing_a_live_index() {
    let delta = |id: &str| {
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":id,
        "type":"function","function":{"name":"list","arguments":"{}"}}]}}]})
    };
    for (id, base) in [
        ("openai", "https://api.openai.com/v1"),
        ("openrouter", ROUTER),
        ("mistral", "https://api.mistral.ai/v1"),
    ] {
        let input = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            delta("first"),
            delta("other")
        );
        let mut state = stream(id, base, &input);
        assert!(
            matches!(state.next_item().await,Some(Ok(StreamChunk::ToolCallStart{call_id,..})) if call_id=="first")
        );
        assert!(
            matches!(state.next_item().await,Some(Ok(StreamChunk::ToolCallArgsDelta{call_id,..})) if call_id=="first")
        );
        assert!(
            matches!(state.next_item().await,Some(Err(ProviderError::Stream{message})) if message.contains("identity"))
        );
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn failed_chat_tool_frames_publish_only_prior_content_and_accounting() {
    for (calls, reason) in [
        (
            json!([{"index":0,"id":"call_a","function":{"arguments":"{}"}}]),
            json!("tool_calls"),
        ),
        (
            json!([{"index":0,"function":{"name":"read","arguments":"{}"}}]),
            json!("stop"),
        ),
        (
            json!([
                {"index":0,"id":"a","function":{"name":"read","arguments":"{\"private\":true}"}},
                {"index":1,"id":"a","function":{"name":"read","arguments":"{}"}}
            ]),
            json!("tool_calls"),
        ),
        (
            json!([{"index":0,"id":"call_a","function":{"name":"read","arguments":"{}"}}]),
            json!(12),
        ),
    ] {
        let before = json!({"choices":[{"delta":{"content":"prior"}}]});
        let failed = json!({"choices":[{"delta":{"content":"private answer","tool_calls":calls},"finish_reason":reason}],
            "usage":{"prompt_tokens":11,"completion_tokens":7,"cost":0.125}});
        let mut state = stream(
            "openrouter",
            ROUTER,
            &format!("data: {before}\n\ndata: {failed}\n\ndata: [DONE]\n\n"),
        );
        assert_eq!(
            state.next_item().await,
            Some(Ok(StreamChunk::TextDelta("prior".into())))
        );
        assert_eq!(
            state.next_item().await,
            Some(Ok(StreamChunk::ProviderCharge { usd: 0.125 }))
        );
        assert!(
            matches!(state.next_item().await,Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==11 && u.output_tokens==7)
        );
        assert!(
            matches!(state.next_item().await,Some(Err(ProviderError::Stream{message})) if !message.contains("private"))
        );
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn mixed_mistral_inputs_drop_the_failed_frame_and_keep_later_usage() {
    let before = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"abc123456","function":{"name":"read","arguments":"{}"}}
    ]}}]});
    let failed = json!({"choices":[{"delta":{"content":"private answer","tool_calls":[
        {"index":0,"function":{"arguments":{"private":true}}}
    ]},"finish_reason":"tool_calls"}]});
    let usage = json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":6}});
    let mut state = stream(
        "mistral",
        "https://api.mistral.ai/v1",
        &format!("data: {before}\n\ndata: {failed}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
    );
    assert_eq!(
        state.next_item().await,
        Some(Ok(StreamChunk::ToolCallStart {
            call_id: "abc123456".into(),
            name: "read".into()
        }))
    );
    assert_eq!(
        state.next_item().await,
        Some(Ok(StreamChunk::ToolCallArgsDelta {
            call_id: "abc123456".into(),
            delta: "{}".into()
        }))
    );
    assert!(matches!(
        state.next_item().await,
        Some(Ok(StreamChunk::Usage(u))) if u.input_tokens == 12 && u.output_tokens == 6
    ));
    assert!(matches!(
        state.next_item().await,
        Some(Err(ProviderError::Stream { message })) if message == "Chat provider sent a malformed tool call delta."
    ));
    assert!(state.next_item().await.is_none());
}

#[tokio::test]
async fn multiline_events_do_not_reparse_growing_prefixes_at_every_line() {
    let mut state = stream("openrouter", ROUTER, "");
    let mut wire = String::from("data: {\n");
    // Even when a nested value ends in a closing brace, no prefix of
    // this array is a complete event. A ] in a string is not a boundary.
    wire.push_str("data: \"extra\": [\n");
    for _ in 0..768 {
        wire.push_str("data: {\"tag\":\"}\\\"[é]\"},\n");
    }
    wire.push_str("data: {}],\n");
    wire.push_str("data: \"choices\":[{\"index\":0,\"delta\":{\"content\":\"kept\"}}]}\n");
    wire.push_str("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n");
    wire.push_str("data: [DONE]\n\n");
    for line in wire.lines() {
        state.process_line(line.as_bytes()).unwrap();
    }
    assert!(
        state.probe_bytes <= wire.len(),
        "decoded {} bytes of candidate boundaries for {} bytes of input",
        state.probe_bytes,
        wire.len()
    );
    assert!(
        matches!(state.next_item().await, Some(Ok(StreamChunk::TextDelta(text))) if text=="kept")
    );
    assert!(matches!(
        state.next_item().await,
        Some(Ok(StreamChunk::Done { .. }))
    ));
    assert!(state.next_item().await.is_none());
}

#[tokio::test]
async fn malformed_stream_frames_name_only_the_fixed_protocol_and_never_retry() {
    for (base, protocol) in [
        (
            "https://example.invalid/PRIVATE/chat/completions",
            "Chat Completions",
        ),
        ("https://example.invalid/PRIVATE/responses", "Responses"),
        (ROUTER, "Chat Completions"),
    ] {
        let mut state = stream(
            if base == ROUTER {
                "openrouter"
            } else {
                "PRIVATE"
            },
            base,
            "event: PRIVATE\ndata: {\"PRIVATE\": \"fixture-key\", broken}\n\ndata: [DONE]\n\n",
        );
        for (result, detail) in [
            (
                state.process_line(b"data: PRIVATE\xff").unwrap_err(),
                "invalid UTF-8 in SSE stream",
            ),
            (
                state
                    .check_patch_event_size(stream_limits::MAX_EVENT + 1)
                    .unwrap_err(),
                "event exceeded the input limit",
            ),
            (
                state.next_item().await.unwrap().unwrap_err(),
                "malformed JSON in SSE data",
            ),
        ] {
            assert!(!result.is_retryable());
            assert!(
                matches!(result, ProviderError::Decode { ref message } if message == &format!("{protocol}: {detail}.")),
                "{result:?}"
            );
        }
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn malformed_frame_shapes_name_the_protocol_and_preserve_usage_without_completion() {
    for (route, malformed, protocol) in [
        (
            "chat/completions",
            json!({"choices":"PRIVATE","usage":{"prompt_tokens":8}}),
            "Chat Completions",
        ),
        (
            "chat/completions",
            json!({"choices":[{"finish_reason":["PRIVATE"]}],"usage":{"prompt_tokens":8}}),
            "Chat Completions",
        ),
        (
            "responses",
            json!({"type":["PRIVATE"],"response":{"usage":{"input_tokens":8}}}),
            "Responses",
        ),
    ] {
        let mut state = stream(
            "PRIVATE",
            &format!("https://example.invalid/PRIVATE/{route}"),
            &format!("data: {malformed}\n\ndata: [DONE]\n\n"),
        );
        assert!(
            matches!(state.next_item().await, Some(Ok(StreamChunk::Usage(u))) if u.input_tokens == 8)
        );
        let error = state.next_item().await.unwrap().unwrap_err();
        assert!(!error.is_retryable());
        assert!(
            matches!(error, ProviderError::Stream {message} if message.contains(protocol) && !message.contains("PRIVATE"))
        );
        assert!(state.next_item().await.is_none());
    }
}

#[tokio::test]
async fn invalid_or_incomplete_data_cannot_resume_at_later_apparent_json_boundaries() {
    for first in ["}", "{", "{\"delta\":\"open", "no-json", "[,", "1e"] {
        let mut state = stream("openrouter", ROUTER, "");
        state
            .process_line(format!("data: {first}").as_bytes())
            .unwrap();
        for _ in 0..512 {
            state.process_line(b"data: ").unwrap();
            state
                .process_line(br#"data: {"ignored":[{"x":"[}]"}]}"#)
                .unwrap();
        }
        state.process_line(b"data: [DONE]").unwrap();
        state.process_line(b"").unwrap();
        assert!(state.probe_bytes <= 64, "{first}: {}", state.probe_bytes);
        assert!(matches!(
            state.next_item().await,
            Some(Err(ProviderError::Decode { .. }))
        ));
        assert!(state.next_item().await.is_none());
    }
}

#[test]
fn candidate_filter_keeps_the_previous_json_boundary_for_escaped_and_nested_parts() {
    for parts in [
        vec!["[", "[", "{\"k\": [1,2,3]}", "]", "]"],
        vec!["   ", "\u{a0}", "\"complete\""],
        vec!["null"],
        vec!["false"],
        vec!["-1.25e3"],
        vec!["[DONE]"],
        vec![r#"{"\":[{}]": "#, r#"{"a":"brace} [\"}é\\"}"#, "}"],
        vec!["{", "\"body\":", r#"["\\", "\"", "\\\"", ["}"]]"#, "}"],
    ] {
        let mut state = stream("openrouter", ROUTER, "");
        for part in parts {
            state.data.push_str(part);
            state.data.push('\n');
            let trimmed = state.data.trim();
            let reference = trimmed == "[DONE]" || serde_json::from_str::<Value>(trimmed).is_ok();
            assert_eq!(
                state.data_buffer_is_complete(),
                reference,
                "{:?}",
                state.data
            );
        }
        assert_eq!(state.probe_bytes, state.data.len(), "{:?}", state.data);
    }
}
