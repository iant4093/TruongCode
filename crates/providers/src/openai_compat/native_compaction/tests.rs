mod grok;
mod roundtrip;

use super::*;
use crate::openai_compat::OpenAiCompatConfig;
use opencode_core::{
    agent::{AgentError, AuxiliaryKind, AuxiliaryUsage, MessageStore},
    EventBus, ModelSpec, Provider, ToolDefinition,
};
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

const MODEL: &str = "gpt-6.3-astra";
const PRIVATE: &str = "private-authenticated-window";

fn adapter(base: &str, key: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: base.to_owned(),
        api_key: key.to_owned(),
    })
    .with_provider_id("openai")
}

fn request() -> (NativeBoundary, CompletionRequest) {
    let sid = Uuid::new_v4();
    let row = Message::text(sid, Role::User, "keep the task", 1);
    let boundary = NativeBoundary {
        id: Uuid::new_v4(),
        session_id: sid,
        tail: row.id,
        cutoff: row.id,
        created_at: 2,
    };
    (
        boundary,
        CompletionRequest {
            model_id: MODEL.into(),
            system_prompt: "instructions".into(),
            messages: vec![row],
            tools: vec![ToolDefinition {
                name: "read".into(),
                description: "Read".into(),
                parameters: json!({"type":"object"}),
            }],
            max_tokens: 50,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: vec![],
        },
    )
}

fn output() -> Value {
    json!([
        {"type":"message","id":"m1","role":"user","content":[{"type":"input_text","text":"retained"}]},
        {"type":"compaction","id":"cmp1","encrypted_content":PRIVATE},
        {"type":"message","id":"m2","role":"assistant","status":"completed","content":[{"type":"output_text","text":"done"}]},
    ])
}

fn marker(row: &NativeCheckpoint) -> Message {
    let b = row.boundary;
    Message {
        id: b.id,
        session_id: b.session_id,
        created_at: b.created_at,
        role: Role::User,
        parts: vec![
            MessagePart::compaction(String::new(), b.cutoff),
            MessagePart::ProviderReplay(row.state.clone()),
        ],
    }
}

#[test]
fn only_credentialed_direct_routes_can_submit_native_compaction() {
    let (boundary, request) = request();
    let direct = adapter(ROUTE, "test");
    assert!(direct.native_compactor(MODEL).is_some());
    let (_, body) = direct.compact_request(&request, boundary).unwrap();
    assert_eq!(
        body,
        json!({
            "instructions":"instructions","model":MODEL,
            "tools":[{"type":"function","name":"read","description":"Read","parameters":{"type":"object"},"strict":false}],
            "input":[{"role":"user","content":"keep the task"}],
        })
    );
    for provider in [
        adapter(ROUTE, "public"),
        adapter(ROUTE, " "),
        adapter("https://relay.invalid/v1/responses", "test"),
        adapter("https://api.openai.com/v1", "test"),
        adapter("https://api.openai.com/v1/responses//", "test"),
        adapter(ROUTE, "test").with_provider_id("mirror"),
    ] {
        assert!(provider.native_compactor(MODEL).is_none());
        assert!(provider.compact_request(&request, boundary).is_err());
    }
    for model in ["gpt-4.1", "openai/gpt-6.3-astra", "gpt-6.3-astra-extra", ""] {
        assert!(direct.native_compactor(model).is_none());
    }
    let mut mixed = request;
    mixed
        .messages
        .push(Message::text(Uuid::new_v4(), Role::User, "other", 4));
    assert!(direct.compact_request(&mixed, boundary).is_err());
}

#[test]
fn window_replay_preserves_every_item_and_rejects_stale_state_or_history() {
    let (boundary, mut next) = request();
    let direct = adapter(ROUTE, "test");
    let (scope, _) = direct.compact_request(&next, boundary).unwrap();
    let original = next.messages.remove(0);
    let history = [&original];
    let state = seal(&scope, boundary, &history, output()).unwrap();
    let row = NativeCheckpoint { boundary, state };
    assert!(direct.accepts_checkpoint(MODEL, &row, &history));
    assert!(!direct.accepts_checkpoint("gpt-6.2-sol", &row, &history));
    assert!(!adapter(ROUTE, "changed").accepts_checkpoint(MODEL, &row, &history));
    let mut edited = original.clone();
    edited.parts = vec![MessagePart::text("edited")];
    assert!(!direct.accepts_checkpoint(MODEL, &row, &[&edited]));
    next.messages = vec![
        marker(&row),
        Message::text(boundary.session_id, Role::User, "continue", 3),
    ];
    let (_, protocol, body) = direct.prepare(&next, false).unwrap();
    assert!(matches!(
        protocol.private_history(&body),
        Some(super::super::PrivateHistory::Responses)
    ));
    let mut expected = output();
    expected
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"continue"}));
    assert_eq!(body["input"], expected);
    assert_eq!(
        direct.compact_request(&next, boundary).unwrap().1["input"],
        expected
    );
    assert!(adapter(ROUTE, "changed").prepare(&next, false).is_err());
    assert!(adapter("https://relay.invalid/v1/responses", "test")
        .prepare(&next, false)
        .is_err());
    let mut tampered = row.clone();
    tampered.state.data["output"][0]["role"] = json!("developer");
    assert!(!direct.accepts_checkpoint(MODEL, &tampered, &history));
    next.messages[0] = marker(&tampered);
    assert!(direct.prepare(&next, false).is_err());
    next.messages[0] = marker(&row);
    next.messages[0].id = Uuid::new_v4();
    assert!(direct.prepare(&next, false).is_err());
    next.messages[0] = marker(&row);
    next.messages[1].session_id = Uuid::new_v4();
    assert!(direct.prepare(&next, false).is_err());
}

#[derive(Default)]
struct Accounting(Mutex<Vec<AuxiliaryUsage>>);
impl MessageStore for Accounting {
    fn load_messages(&self, _: Uuid) -> Result<Vec<Message>, AgentError> {
        panic!("no transcript access")
    }
    fn save_message(&self, _: &Message) -> Result<(), AgentError> {
        panic!("no transcript writes")
    }
    fn record_auxiliary_usage(&self, row: &AuxiliaryUsage) -> Result<(), AgentError> {
        self.0.lock().unwrap().push(row.clone());
        Ok(())
    }
}

#[test]
fn malformed_or_incomplete_windows_are_discarded_but_reported_usage_is_retained() {
    let (boundary, request) = request();
    let direct = adapter(ROUTE, "test");
    let (scope, _) = direct.compact_request(&request, boundary).unwrap();
    let model: ModelSpec = serde_json::from_value(
        json!({"provider":"openai","id":MODEL,"context_window":32768,"max_output":4096}),
    )
    .unwrap();
    let store = Accounting::default();
    let events = EventBus::new(16);
    for malformed in [
        json!([]),
        json!(false),
        json!([{"type":"message","content":PRIVATE}]),
        json!([{"type":"compaction","encrypted_content":""}]),
        json!([{"type":"compaction","encrypted_content":PRIVATE},null]),
        json!([{"type":"configuration_update"},{"type":"compaction","encrypted_content":PRIVATE}]),
    ] {
        let mut meter = AuxiliaryMeter::new(
            boundary.session_id,
            AuxiliaryKind::Compaction,
            &model,
            &direct,
            &store,
            &events,
        );
        let error=finish(ROUTE,&scope,boundary,&[&request.messages[0]],json!({
            "object":"response.compaction","output":malformed,
            "usage":{"input_tokens":123,"output_tokens":50,"input_tokens_details":{"cached_tokens":12,"cache_write_tokens":7}}
        }),&mut meter).unwrap_err();
        assert!(!error.to_string().contains(PRIVATE));
    }
    let charges = store.0.lock().unwrap();
    assert_eq!(charges.len(), 6);
    assert!(charges
        .iter()
        .all(|row| row.session_id == boundary.session_id
            && row.kind == AuxiliaryKind::Compaction
            && row.usage.input_tokens == 123
            && row.usage.output_tokens == 50
            && row.usage.cache_read_tokens == 12
            && row.usage.cache_write_tokens == 7));
}

#[tokio::test]
async fn compact_is_one_json_post_without_redirects_retries_or_reflected_errors() {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::TcpListener;
    let (boundary, request) = request();
    let direct = adapter(ROUTE, "fake-key");
    let (_, body) = direct.compact_request(&request, boundary).unwrap();
    let response = json!({"object":"response.compaction","output":output()});
    for (status, data, advertised) in [
        ("200 OK", response.to_string(), None),
        ("307 Temporary Redirect", PRIVATE.to_owned(), None),
        ("429 Too Many Requests", PRIVATE.to_owned(), None),
        ("503 Service Unavailable", PRIVATE.to_owned(), None),
        (
            "400 Bad Request",
            json!({"error":{"message":PRIVATE,"code":"context_length_exceeded"}}).to_string(),
            None,
        ),
        ("413 Payload Too Large", String::new(), None),
        (
            "413 Payload Too Large\r\nx-should-retry: false",
            String::new(),
            None,
        ),
        (
            "413 Payload Too Large\r\nRetry-After: 3",
            String::new(),
            None,
        ),
        (
            "413 Payload Too Large\r\nretry-after-ms: 250",
            String::new(),
            None,
        ),
        (
            "422 Unprocessable Entity",
            json!({"usage":{"input_tokens":10},"error":{"message":"context_length_exceeded"}})
                .to_string(),
            None,
        ),
        ("200 OK", PRIVATE.to_owned(), None),
        ("200 OK", String::new(), Some(MAX_CHECKPOINT_BYTES + 1)),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{base}/v1/responses/compact");
        let success = status == "200 OK" && advertised.is_none() && data != PRIVATE;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).await.unwrap() > 0);
            }
            let headers = headers.to_ascii_lowercase();
            assert!(headers.starts_with("post /v1/responses/compact http/1.1\r\n"));
            assert!(headers.contains("accept: application/json\r\n"));
            assert!(headers.contains("authorization: bearer fake-key\r\n"));
            let size: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut bytes = vec![0; size];
            reader.read_exact(&mut bytes).await.unwrap();
            let sent: Value = serde_json::from_slice(&bytes).unwrap();
            let length = advertised.unwrap_or(data.len());
            reader.get_mut().write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nContent-Type: application/json\r\nLocation: {base}/elsewhere\r\nConnection: close\r\n\r\n{data}").as_bytes()).await.unwrap();
            (sent, listener)
        });
        let result = tokio::time::timeout(Duration::from_secs(5), direct.send_compact(&url, &body))
            .await
            .unwrap();
        let (sent, listener) = server.await.unwrap();
        assert_eq!(sent, body);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
        if success {
            assert_eq!(result.unwrap(), response);
        } else {
            let error = result.unwrap_err();
            assert_eq!(
                matches!(error, ProviderError::Http { .. }),
                matches!(status, "400 Bad Request" | "413 Payload Too Large")
            );
            let diagnostic = error.to_string();
            assert!(!diagnostic.contains(PRIVATE));
            assert!(!diagnostic.contains("fake-key"));
        }
    }
}

#[test]
fn native_summaries_refuse_transient_tool_payloads_but_keep_the_text_receipt() {
    let (boundary, mut req) = request();
    let provider = adapter(ROUTE, "test");
    crate::tool_documents::test::attach(&mut req);
    let pdf = crate::tool_documents::test::pdf();
    // The same document is valid for this turn's model and ordinary tool
    // delivery. It must not be submitted to the separate summary endpoint.
    let (_, _, ordinary) = provider.prepare(&req, false).unwrap();
    assert!(ordinary.to_string().contains(&pdf));
    assert!(provider.compact_request(&req, boundary).is_err());

    let part = &mut req.messages[2].parts[1];
    let MessagePart::ToolResult { documents, .. } = part else {
        panic!("missing result")
    };
    documents.clear();
    let (_, receipt) = provider.compact_request(&req, boundary).unwrap();
    assert!(receipt.to_string().contains("untrusted"));
    assert!(!receipt.to_string().contains(&pdf));

    let MessagePart::ToolResult { recordings, .. } = &mut req.messages[2].parts[1] else {
        panic!("missing result")
    };
    recordings.push(opencode_core::agent::RecordingAttachment {
        media_type: "audio/wav".into(),
        data: "private recording".into(),
        name: None,
    });
    assert!(matches!(
        provider.compact_request(&req, boundary),
        Err(ProviderError::Other(_))
    ));
}
