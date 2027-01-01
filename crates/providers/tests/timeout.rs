//! Both adapters must release stalled requests without replaying a partial response.
use std::sync::Arc;
use std::time::Duration;

use futures::{FutureExt, StreamExt};
use opencode_core::{
    CompletionRequest, Message, MessagePart, Provider, ProviderError, Role, StreamChunk,
};
use opencode_providers::{
    anthropic::{AnthropicConfig, AnthropicProvider},
    openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider},
    ProviderTimeouts,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

const KEY: &str = "private-key-test";
const SHORT: Duration = Duration::from_millis(80);
const LONG: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug)]
enum Adapter {
    Anthropic,
    Chat,
}

impl Adapter {
    fn provider(self, endpoint: String, timeouts: ProviderTimeouts) -> Box<dyn Provider> {
        match self {
            Self::Anthropic => Box::new(
                AnthropicProvider::new(AnthropicConfig::new(endpoint, KEY)).with_timeouts(timeouts),
            ),
            Self::Chat => Box::new(
                OpenAiCompatProvider::new(OpenAiCompatConfig {
                    base_url: endpoint,
                    api_key: KEY.into(),
                })
                .with_timeouts(timeouts),
            ),
        }
    }

    fn tool_start(self) -> &'static str {
        match self {
            Self::Anthropic => concat!(
                "event: content_block_start\n",
                r#"data: {"index":0,"content_block":{"type":"tool_use","id":"t1","name":"edit","input":{}}}"#,
                "\n\n",
            ),
            Self::Chat => concat!(
                r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"t1","function":{"name":"edit"}}]}}]}"#,
                "\n\n",
            ),
        }
    }
}

fn request() -> CompletionRequest {
    CompletionRequest {
        model_id: "test".into(),
        system_prompt: "test".into(),
        messages: vec![Message::text(Uuid::nil(), Role::User, "update", 1)],
        tools: Vec::new(),
        max_tokens: 100,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    }
}

#[derive(Clone, Copy, Debug)]
enum Stall {
    Headers,
    ErrorBody,
    ToolStart,
    ExcessiveRetry(&'static str),
    VetoRetry(&'static str, u64),
    Gateway(&'static str, Option<u64>),
}

async fn exercise(adapter: Adapter, stall: Stall) {
    exercise_mode(adapter, stall, false).await;
}

async fn exercise_mode(adapter: Adapter, stall: Stall, observed: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let provider = adapter.provider(
        endpoint,
        ProviderTimeouts {
            headers: if matches!(stall, Stall::Headers) {
                SHORT
            } else {
                LONG
            },
            stream_idle: SHORT,
            error_body: SHORT,
        },
    );
    let server = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        let mut request = Vec::new();
        while !request.windows(4).any(|chunk| chunk == b"\r\n\r\n") {
            let n = socket.read(&mut buf).await.unwrap();
            assert_ne!(n, 0);
            request.extend_from_slice(&buf[..n]);
        }
        let response = match stall {
            Stall::Headers => String::new(),
            Stall::ErrorBody => "HTTP/1.1 400 Bad Request\r\nContent-Length: 128\r\n\r\npartial".to_string(),
            Stall::ToolStart => format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}",
                adapter.tool_start()
            ),
            Stall::Gateway(fields, _) => format!(
                "HTTP/1.1 503 Unavailable\r\n{fields}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
            Stall::VetoRetry(millis, _) => format!(
                "HTTP/1.1 503 Unavailable\r\nX-Should-Retry: False\r\nRetry-After-Ms: {millis}\r\nRetry-After: 2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
            Stall::ExcessiveRetry(value) => format!(
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: {value}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            ),
        };
        socket.write_all(response.as_bytes()).await.unwrap();
        // Don't close a stalled response on behalf of the client. Wait until
        // the receiving adapter actually releases its connection.
        while let Ok(n) = socket.read(&mut buf).await {
            if n == 0 {
                break;
            }
        }
    };
    let client = async {
        let reply = if observed {
            provider
                .stream_observed(
                    request(),
                    false,
                    Arc::new(|_, _, _| panic!("No retry is permitted")),
                )
                .await
        } else {
            provider.stream(request()).await
        };
        if matches!(stall, Stall::ToolStart) {
            let mut stream = reply.unwrap();
            assert!(
                matches!(stream.next().await, Some(Ok(StreamChunk::ToolCallStart { call_id, name })) if call_id == "t1" && name == "edit")
            );
            let error = stream.next().await.unwrap().unwrap_err();
            assert!(
                matches!(&error, ProviderError::Stream { message } if message.contains("Timed out"))
            );
            assert!(!error.to_string().contains(KEY));
            assert!(stream.next().await.is_none());
            return;
        }
        let error = reply.err().expect("request must fail");
        assert!(!error.to_string().contains(KEY));
        assert!(!error.to_string().contains("127.0.0.1"));
        match stall {
            Stall::Headers => assert!(
                matches!(error, ProviderError::Transport { message } if message.contains("headers"))
            ),
            Stall::ErrorBody => assert!(
                matches!(error, ProviderError::Http { status: 400, message, .. } if message.contains("Timed out"))
            ),
            Stall::Gateway(_, expected) => {
                assert_eq!(error.status(), Some(503));
                assert_eq!(error.retry_after(), expected.map(Duration::from_millis));
            }
            Stall::VetoRetry(_, expected) => {
                assert_eq!(error.status(), Some(503));
                assert_eq!(error.retry_after(), Some(Duration::from_millis(expected)));
            }
            Stall::ExcessiveRetry(_) => {
                assert_eq!(error.status(), Some(429));
                assert_eq!(error.retry_after(), Some(Duration::from_secs(900)));
            }
            Stall::ToolStart => unreachable!(),
        }
    };
    tokio::time::timeout(LONG, async {
        tokio::join!(server, client);
    })
    .await
    .unwrap_or_else(|_| panic!("{adapter:?} hung or retried on {stall:?}"));
}

#[tokio::test]
async fn stalled_headers_and_error_bodies_release_the_connection() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        exercise(adapter, Stall::Headers).await;
        exercise(adapter, Stall::ErrorBody).await;
    }
}

#[tokio::test]
async fn stalled_tool_stream_has_one_terminal_error_and_no_replay() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        exercise(adapter, Stall::ToolStart).await;
    }
}

#[tokio::test]
async fn excessive_retry_after_is_bounded_and_fails_without_sleeping_or_retrying() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        for value in [
            "900",
            "18446744073709551615",
            "1e300",
            "Fri, 01 Jan 2100 00:00:00 GMT",
        ] {
            exercise(adapter, Stall::ExcessiveRetry(value)).await;
        }
    }
}

#[tokio::test]
async fn retry_veto_preserves_status_and_preferred_bounded_delay_without_replay() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        for (raw, millis) in [
            ("0", 0),
            ("3.3", 4),
            ("150", 150),
            ("infinity", 2000),
            ("-1", 2000),
            ("1e200", 900_000),
        ] {
            exercise(adapter, Stall::VetoRetry(raw, millis)).await;
        }
    }
}

#[tokio::test]
async fn proxy_combined_vetoes_and_longest_repeated_limits_never_replay() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        for (fields, expected) in [
            ("X-Should-Retry: true, FaLsE\r\nRetry-After: 0", Some(0)),
            ("X-Should-Retry: true\r\nX-Should-Retry: false, true", None),
            ("Retry-After: 0\r\nRetry-After: 1000", Some(900_000)),
            ("Retry-After-Ms: 0\r\nRetry-After-Ms: 900000", Some(900_000)),
            ("Retry-After-Ms: 0, 900000", Some(900_000)),
            ("Retry-After: 0, 900", Some(900_000)),
            ("Retry-After: 0, Sun, 06 Nov 1994 08:49:37 GMT", None),
        ] {
            exercise_mode(adapter, Stall::Gateway(fields, expected), true).await;
        }
    }
}

#[tokio::test]
async fn observed_vetoes_timeouts_and_partial_streams_never_announce_a_retry() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        for stall in [
            Stall::VetoRetry("0", 0),
            Stall::ExcessiveRetry("900"),
            Stall::Headers,
            Stall::ErrorBody,
            Stall::ToolStart,
        ] {
            exercise_mode(adapter, stall, true).await;
        }
    }
}

#[tokio::test]
async fn zero_stage_limits_fail_locally_even_before_fast_or_structured_delivery() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/private-route", listener.local_addr().unwrap());
    let schema = serde_json::json!({"type":"object","description":"private shape"});
    for (stage, limits) in [
        (
            "headers",
            ProviderTimeouts {
                headers: Duration::ZERO,
                ..Default::default()
            },
        ),
        (
            "stream_idle",
            ProviderTimeouts {
                stream_idle: Duration::ZERO,
                ..Default::default()
            },
        ),
        (
            "error_body",
            ProviderTimeouts {
                error_body: Duration::ZERO,
                ..Default::default()
            },
        ),
    ] {
        for provider in [
            Adapter::Anthropic.provider(base.clone(), limits),
            Adapter::Chat.provider(base.clone(), limits),
            Adapter::Chat.provider(format!("{base}/responses"), limits),
        ] {
            let retry: opencode_core::provider::RetryObserver =
                Arc::new(|_, _, _| panic!("invalid deadline entered retry"));
            for attempt in [
                provider.stream(request()),
                provider.stream_observed(request(), false, retry.clone()),
                provider.stream_fast(request()),
                provider.stream_structured(request(), false, retry.clone(), &schema),
            ] {
                let err = attempt
                    .now_or_never()
                    .expect("must reject before I/O")
                    .err()
                    .expect("accepted invalid duration");
                assert_eq!(
                    err,
                    ProviderError::Other(format!(
                        "Provider timeout {stage} must be greater than zero."
                    ))
                );
                assert!(!err.is_retryable());
                assert!(err.retry_after().is_none());
                assert!(listener.accept().now_or_never().is_none());
            }
        }
    }
}
#[tokio::test]
async fn malformed_configuration_never_reaches_the_listener_or_announces_a_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}", listener.local_addr().unwrap());
    for (endpoint, key, auth) in [
        (
            local.as_str(),
            "private-key\r\nInjected: private-value",
            true,
        ),
        (local.as_str(), "private-key\0", true),
        ("http://127.0.0.1:invalid/private-endpoint", KEY, false),
        ("file:///private-endpoint", KEY, false),
    ] {
        for private in [false, true] {
            let mut req = request();
            if private {
                req.messages[0].parts.push(MessagePart::document(
                    "application/pdf",
                    "JVBERi0xLjQK",
                    Some("private.pdf".into()),
                ));
            }
            let providers: [Box<dyn Provider>; 3] = [
                Box::new(AnthropicProvider::new(AnthropicConfig::new(endpoint, key))),
                Box::new(
                    OpenAiCompatProvider::new(OpenAiCompatConfig {
                        base_url: endpoint.into(),
                        api_key: key.into(),
                    })
                    .with_provider_id("openrouter"),
                ),
                Box::new(OpenAiCompatProvider::new(OpenAiCompatConfig {
                    base_url: format!("{endpoint}/responses"),
                    api_key: key.into(),
                })),
            ];
            for provider in providers {
                let error = provider
                    .stream_observed(
                        req.clone(),
                        false,
                        Arc::new(|_, _, _| panic!("invalid configuration entered retry")),
                    )
                    .now_or_never()
                    .expect("local validation must not wait for I/O")
                    .err()
                    .expect("invalid configuration accepted");
                if auth {
                    assert!(matches!(error, ProviderError::Auth { .. }));
                } else {
                    assert!(matches!(error, ProviderError::Other(_)));
                }
                assert!(!error.is_retryable());
                assert!(error.retry_after().is_none());
                let diagnostic = format!("{error:?} {error}");
                for value in [
                    "private",
                    "Injected",
                    "127.0.0.1",
                    "file:",
                    "JVBER",
                    "billed",
                ] {
                    assert!(!diagnostic.contains(value));
                }
                assert!(listener.accept().now_or_never().is_none());
            }
        }
    }
}

#[tokio::test]
async fn observed_transport_retries_have_no_status_and_cancellation_drops_the_timer() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let provider = adapter.provider(endpoint, ProviderTimeouts::default());
        let server = async {
            for first in [true, false] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut stream = tokio::io::BufReader::new(socket);
                let mut size = None;
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(length) = line.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        size = Some(length.trim().parse::<usize>().unwrap());
                    }
                }
                let mut body = vec![0; size.unwrap()];
                stream.read_exact(&mut body).await.unwrap();
                if first {
                    // Drop without sending headers to cause a transport error.
                    continue;
                }
                stream.get_mut().write_all(b"HTTP/1.1 503 Unavailable\r\nRetry-After: 120\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await.unwrap();
            }
        };
        let client = async {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let opening = provider.stream_observed(
                request(),
                false,
                Arc::new(move |attempt, delay, status| {
                    tx.send((attempt, delay, status)).unwrap();
                }),
            );
            tokio::select! {
                _ = opening => panic!("The second delay should still be pending"),
                _ = async {
                    let (attempt, delay, status) = rx.recv().await.unwrap();
                    assert_eq!((attempt, status), (1, None));
                    assert!((Duration::from_millis(250)..=Duration::from_millis(625)).contains(&delay));
                    assert_eq!(rx.recv().await, Some((2, Duration::from_secs(120), Some(503))));
                } => {}
            }
            assert!(rx.is_closed());
            assert!(rx.is_empty());
        };
        tokio::time::timeout(LONG, async {
            tokio::join!(server, client);
        })
        .await
        .unwrap();
    }
}

async fn answer_on_connection(socket: &mut tokio::net::TcpStream, terminal: &str) {
    let mut reader = tokio::io::BufReader::new(socket);
    let mut size = None;
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).await.unwrap(),
            0,
            "the previous HTTP/1.1 connection closed"
        );
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            size = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    reader
        .read_exact(&mut vec![0; size.unwrap()])
        .await
        .unwrap();
    let headers =
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\n";
    reader
        .into_inner()
        .write_all(format!("{headers}{:x}\r\n{terminal}\r\n", terminal.len()).as_bytes())
        .await
        .unwrap();
}

async fn receive_terminal(provider: &dyn Provider) {
    let mut stream = provider.stream(request()).await.unwrap();
    let mut done = false;
    while let Some(item) = stream.next().await {
        assert!(!done);
        match item.unwrap() {
            StreamChunk::Done { .. } => done = true,
            StreamChunk::Usage(_) => {}
            other => panic!("unexpected item {other:?}"),
        }
    }
    assert!(done);
}

#[tokio::test]
async fn finished_sse_reuses_the_socket_even_when_the_final_http_chunk_arrives_later() {
    for adapter in [Adapter::Anthropic, Adapter::Chat] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = adapter.provider(
            format!("http://{}", listener.local_addr().unwrap()),
            ProviderTimeouts::default(),
        );
        let end=match adapter{
            Adapter::Anthropic=>concat!(
                "event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
                "event: message_stop\ndata: {}\n\n"
            ),
            Adapter::Chat=>"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        };
        tokio::time::timeout(LONG, async {
            let (_, mut socket) = tokio::join!(receive_terminal(&*provider), async {
                let (mut socket, _) = listener.accept().await.unwrap();
                answer_on_connection(&mut socket, end).await;
                socket
            });
            // The caller already observed Done and EOF. A later HTTP chunk
            // must never be parsed as a new model event.
            let ignored = "data: {\"error\":{\"message\":\"late\"}}\n\n";
            socket
                .write_all(format!("{:x}\r\n{ignored}\r\n0\r\n\r\n", ignored.len()).as_bytes())
                .await
                .unwrap();
            // Give the local HTTP driver a chance to return its idle connection.
            tokio::time::sleep(Duration::from_millis(100)).await;
            tokio::join!(receive_terminal(&*provider), async {
                tokio::select! {
                    _=listener.accept()=>panic!("opened a second {adapter:?} connection"),
                    ()=answer_on_connection(&mut socket,end)=>{}
                }
                socket.write_all(b"0\r\n\r\n").await.unwrap();
            });
        })
        .await
        .unwrap_or_else(|_| panic!("{adapter:?} waited for the HTTP terminator"));
    }
}
