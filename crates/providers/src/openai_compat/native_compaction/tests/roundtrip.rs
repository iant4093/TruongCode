//! Use the real production encoder, streamed decoder, native window and
//! repository. Only the destination of each HTTP POST is replaced here.
use super::*;
use crate::response_error::Media;
use opencode_core::{
    agent::{AgentRunner, AgentRunnerConfig, CompactionOptions},
    ProviderStream,
};
use opencode_storage::{
    repository::{NewSession, SqliteRepository},
    stats::read_stats,
};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
};

struct Local {
    adapter: OpenAiCompatProvider,
    base: String,
}

#[async_trait]
impl Provider for Local {
    fn name(&self) -> &str {
        self.adapter.name()
    }

    fn native_compactor(&self, model: &str) -> Option<&dyn NativeCompactor> {
        self.adapter.compaction_available(model).then_some(self)
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        let (url, protocol, body) = self.adapter.prepare(&request, false)?;
        assert_eq!(url, ROUTE);
        let private = protocol.private_history(&body);
        let client = self.adapter.client.as_ref().unwrap();
        let response = self
            .adapter
            .send_attempt(client, &format!("{}/v1/responses", self.base), &body)
            .await?;
        if !response.status().is_success() {
            return Err(self
                .adapter
                .classify_http_error(response, private, Media::None, false)
                .await
                .0);
        }
        Ok(self
            .adapter
            .response_stream(response, protocol, Media::None, !request.tools.is_empty()))
    }
}

#[async_trait]
impl NativeCompactor for Local {
    async fn compact_window(
        &self,
        request: CompletionRequest,
        boundary: NativeBoundary,
        canonical: &[&Message],
        meter: &mut AuxiliaryMeter<'_>,
    ) -> Result<ProviderReplay, ProviderError> {
        let (scope, body) = self.adapter.compact_request(&request, boundary)?;
        let response = self
            .adapter
            .send_compact(&format!("{}/v1/responses/compact", self.base), &body)
            .await?;
        finish(ROUTE, &scope, boundary, canonical, response, meter)
    }

    fn accepts_checkpoint(
        &self,
        model: &str,
        window: &NativeCheckpoint,
        canonical: &[&Message],
    ) -> bool {
        self.adapter.accepts_checkpoint(model, window, canonical)
    }
}

async fn serve(listener: TcpListener, reject: bool) -> Vec<Value> {
    serve_window(
        listener,
        reject,
        json!({
                "object":"response.compaction","output":output(),
                "usage":{"input_tokens":123,"output_tokens":12},
        }),
    )
    .await
}

pub(super) async fn serve_window(listener: TcpListener, reject: bool, window: Value) -> Vec<Value> {
    let mut requests = Vec::new();
    let mut responses = vec![("200 OK", "application/json", window.to_string())];
    if reject {
        responses.push(("400 Bad Request","application/json",json!({"error":{
            "code":"invalid_encrypted_content","message":format!("invalid encrypted content {PRIVATE}"),
        }}).to_string()));
    }
    let event = json!({"type":"response.completed","response":{"id":"resp_reply","status":"completed",
        "output":[{"type":"message","id":"answer","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"continued successfully"}]}],
        "usage":{"input_tokens":28,"output_tokens":7}
    }});
    responses.push(("200 OK", "text/event-stream", format!("data: {event}\n\n")));
    for (status, kind, payload) in responses {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut headers).await.unwrap() > 0);
        }
        let path = if requests.is_empty() {
            "/v1/responses/compact"
        } else {
            "/v1/responses"
        };
        assert!(headers.starts_with(&format!("POST {path} HTTP/1.1\r\n")));
        let headers = headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer fake-key\r\n"));
        let len: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        assert!(len < 64 * 1024);
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await.unwrap();
        requests.push(serde_json::from_slice(&buf).unwrap());
        reader.get_mut().write_all(format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()
        ).as_bytes()).await.unwrap();
    }
    requests
}

fn build(path: &Path, id: Uuid, base: &str, key: &str, events: &EventBus) -> AgentRunner {
    let provider = Local {
        adapter: adapter(ROUTE, key),
        base: base.to_owned(),
    };
    let model = serde_json::from_value(json!({
        "provider":"openai","id":MODEL,"context_window":32768,"max_output":4096
    }))
    .unwrap();
    let repo = Arc::new(SqliteRepository::open(path).unwrap());
    let mut config = AgentRunnerConfig::new(id, Arc::new(provider), model, "trusted", repo);
    config.events = events.clone();
    AgentRunner::new_with_compaction(
        config,
        CompactionOptions {
            native_models: vec![MODEL.to_owned()],
            ..Default::default()
        },
    )
}

async fn handoff(reject: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("conversation.db");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(serve(listener, reject));
    let events = EventBus::new(100);
    let mut receive = events.subscribe();
    let repo = SqliteRepository::open(&path).unwrap();
    let id = repo
        .create_session(&NewSession::new("/project", MODEL))
        .unwrap()
        .id;
    let first = Message::text(id, Role::User, "first user message", 1);
    let answer = Message::text(id, Role::Assistant, "first answer", 2);
    for row in [&first, &answer] {
        repo.save_message(row).unwrap();
    }
    drop(repo);
    let compacted = build(&path, id, &base, "fake-key", &events)
        .compact_now()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(compacted.compacted_up_to_message_id, answer.id);
    assert!(!compacted.summary.contains(PRIVATE));
    {
        let repo = SqliteRepository::open(&path).unwrap();
        assert!(repo.native_checkpoint(id).unwrap().is_some());
        assert_eq!(
            repo.load_messages(id).unwrap(),
            [first.clone(), answer.clone()]
        );
        let stats = read_stats(&path, None, 0, i64::MAX).unwrap();
        assert_eq!(stats.usage.compactions, 1);
        assert_eq!(stats.usage.input_tokens, 123);
        assert_eq!(stats.usage.output_tokens, 12);
    }
    // No runner, provider, store handle or request cache crosses the restart.
    build(&path, id, &base, "fake-key", &events)
        .run_turn("next instruction")
        .await
        .unwrap();
    let calls = server.await.unwrap();
    assert_eq!(
        calls[0]["input"],
        json!([
            {"role":"user","content":"first user message"},{"role":"assistant","content":"first answer"}
        ])
    );
    let mut expected = output();
    expected
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"next instruction"}));
    assert_eq!(calls[1]["input"], expected);
    if reject {
        assert!(!calls[2].to_string().contains(PRIVATE));
        assert_eq!(
            calls[2]["input"],
            json!([
                {"role":"user","content":"first user message"},{"role":"assistant","content":"first answer"},
                {"role":"user","content":"next instruction"}
            ])
        );
    }
    let repo = SqliteRepository::open(&path).unwrap();
    assert_eq!(repo.native_checkpoint(id).unwrap().is_some(), !reject);
    let rows = repo.load_messages(id).unwrap();
    assert_eq!(rows[..2], [first, answer]);
    let text = serde_json::to_string(&rows).unwrap();
    assert!(!text.contains(PRIVATE));
    assert!(text.contains("continued successfully"));
    assert_eq!(text.matches("next instruction").count(), 1);
    let stats = read_stats(&path, None, 0, i64::MAX).unwrap();
    assert_eq!(stats.usage.compactions, 1);
    assert_eq!(stats.usage.input_tokens, 151);
    while let Ok(event) = receive.try_recv() {
        assert!(!serde_json::to_string(&event).unwrap().contains(PRIVATE));
    }
}

#[tokio::test]
async fn sqlite_restart_replays_a_whole_window_and_recovers_a_rejected_receipt_once() {
    for reject in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), handoff(reject))
            .await
            .unwrap();
    }
}
