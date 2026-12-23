use super::*;
use opencode_core::{
    agent::{NoopFileTracker, NoopSnapshotManager},
    AgentMode, EventBus, PermissionDecision, PermissionError, PermissionRequest,
    PermissionRequester,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Gate {
    decision: Result<PermissionDecision, PermissionError>,
    requests: Mutex<Vec<PermissionRequest>>,
}

#[async_trait]
impl PermissionRequester for Gate {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests.lock().unwrap().push(request);
        self.decision.clone()
    }
}

fn context(decision: Result<PermissionDecision, PermissionError>) -> (ToolContext, Arc<Gate>) {
    let gate = Arc::new(Gate {
        decision,
        requests: Mutex::default(),
    });
    let ctx = ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "classify-once".into(),
        workspace_root: PathBuf::new(),
        working_dir: PathBuf::new(),
        agent_mode: AgentMode::Plan,
        cancel: CancellationToken::new(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: gate.clone(),
        events: EventBus::new(16),
    };
    (ctx, gate)
}

async fn local() -> (ClassifyTool, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut tool = ClassifyTool::new(KEY.into());
    tool.test_address = Some(listener.local_addr().unwrap());
    (tool, listener)
}

async fn request_body(socket: &mut TcpStream) -> Value {
    read_request(socket, false).await
}

async fn read_request(socket: &mut TcpStream, google: bool) -> Value {
    let mut buffer = Vec::new();
    let mut chunk = [0; 2048];
    loop {
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        buffer.extend_from_slice(&chunk[..n]);
        assert!(buffer.len() < 16 * 1024);
        let Some(index) = buffer.windows(4).position(|v| v == b"\r\n\r\n") else {
            continue;
        };
        let headers = std::str::from_utf8(&buffer[..index])
            .unwrap()
            .to_ascii_lowercase();
        if google {
            assert!(headers.starts_with("post /v1beta/decisions http/1.1\r\n"));
            assert!(headers.contains(&format!("x-goog-api-key: {KEY}\r\n")));
            assert!(!headers.contains("authorization:"));
            assert_eq!(headers.matches(KEY).count(), 1);
        } else {
            assert!(headers.starts_with("post /v1/decisions http/1.1\r\n"));
            assert!(headers.contains(&format!("authorization: bearer {KEY}")));
            assert!(!headers.contains("x-goog-api-key:"));
        }
        assert!(headers.contains("content-type: application/json"));
        let length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let data = &buffer[index + 4..];
        if data.len() >= length {
            return serde_json::from_slice(data).unwrap();
        }
    }
}

async fn exchange(status: u16, headers: &str, body: &str) -> Result<ToolOutput, ToolError> {
    let (tool, listener) = local().await;
    let (ctx, gate) = context(Ok(PermissionDecision::Allow));
    let location = format!(
        "http://{}/should-not-follow",
        listener.local_addr().unwrap()
    );
    let reply = format!(
        "HTTP/1.1 {status} Test\r\nConnection: close\r\nX-Test: {RAW}\r\n\
         Location: {location}\r\n{headers}\r\n{body}"
    );
    let mut calls = 0;
    let serve = async {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            calls += 1;
            assert_eq!(calls, 1, "must not retry, redirect, or double-charge");
            assert_eq!(
                gate.requests.lock().unwrap().len(),
                1,
                "permission before network"
            );
            let value = request_body(&mut socket).await;
            let expected = json!({
                "model":"gpt-6-luna",
                "input":[{"role":"user","content":[{"type":"input_text","text":PRIVATE}]}],
                "questions":[question("bug")]
            });
            assert_eq!(value, expected);
            // The client can close early on an oversize body or HTTP error.
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    };
    let result = timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = tool.execute(example(), &ctx) => result,
            _ = serve => unreachable!(),
        }
    })
    .await
    .expect("loopback response");
    assert_eq!(calls, 1);
    let requests = gate.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].session_id, ctx.session_id);
    assert_eq!(requests[0].action, PermissionAction::Subagent);
    assert_eq!(requests[0].target, "classify:openai/gpt-6-luna");
    assert!(requests[0].description.is_none());
    for marker in [KEY, PRIVATE, RAW] {
        assert!(!format!("{result:?} {requests:?}").contains(marker));
    }
    result
}

#[tokio::test]
async fn permission_before_direct_post_and_no_evidence_in_results() {
    let mut response = decision();
    response["answers"][0]["extra"] = json!({"instructions":RAW,"input":PRIVATE,"key":KEY});
    let output = exchange(200, "", &response.to_string()).await.unwrap();
    assert_eq!(output.content, "bug: true 0.8200");
    assert_eq!(output.metadata["tokens"]["total_tokens"], 27);
}

#[tokio::test]
async fn deny_cancel_and_invalid_arguments_never_connect() {
    let (tool, listener) = local().await;
    let (ctx, gate) = context(Ok(PermissionDecision::Deny));
    let denied = tool.execute(example(), &ctx).await.unwrap_err();
    assert_eq!(
        denied,
        ToolError::PermissionDenied {
            action: PermissionAction::Subagent,
            target: TARGET.into()
        }
    );
    assert_eq!(gate.requests.lock().unwrap().len(), 1);
    let (ctx, _) = context(Err(PermissionError::Other(format!("{PRIVATE} {KEY}"))));
    let error = tool.execute(example(), &ctx).await.unwrap_err();
    assert!(!error.to_string().contains(KEY));
    assert!(!error.to_string().contains(PRIVATE));
    let (ctx, gate) = context(Ok(PermissionDecision::Allow));
    let mut sensitive = example();
    sensitive["input"] = json!(format!("pasted {KEY}"));
    assert!(matches!(
        tool.execute(sensitive, &ctx).await,
        Err(ToolError::InvalidArguments(_))
    ));
    assert!(matches!(
        tool.execute(json!({"invalid":PRIVATE}), &ctx).await,
        Err(ToolError::InvalidArguments(_))
    ));
    ctx.cancel.cancel();
    assert_eq!(
        tool.execute(example(), &ctx).await.unwrap_err(),
        ToolError::Cancelled
    );
    assert!(gate.requests.lock().unwrap().is_empty());
    assert!(timeout(Duration::from_millis(50), listener.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn redirects_rate_limits_and_explicit_errors_do_not_retry_or_echo() {
    let echoed = format!("{KEY} {PRIVATE} {RAW}");
    for status in [307, 401, 403, 413, 429, 500, 503] {
        let error = exchange(status, "Retry-After: 0\r\n", &echoed)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(&status.to_string()));
    }
    let mut body = decision();
    body["error"] = json!({"message":echoed});
    let error = exchange(200, "", &body.to_string()).await.unwrap_err();
    assert!(error.to_string().contains("reported a failure"));
    let malformed = exchange(200, "", &echoed).await.unwrap_err();
    assert!(malformed
        .to_string()
        .contains("Invalid OpenAI Decisions response"));
}

#[tokio::test]
async fn oversize_bodies_are_rejected_with_or_without_content_length() {
    let declared = format!("Content-Length: {}\r\n", MAX_RESPONSE + 1);
    let too_large = "x".repeat(MAX_RESPONSE + 1);
    for (headers, body) in [(declared.as_str(), ""), ("", too_large.as_str())] {
        let error = exchange(200, headers, body).await.unwrap_err();
        assert!(error.to_string().contains("exceeded 1 MiB"));
    }
}

#[tokio::test]
async fn cancellation_interrupts_a_stalled_response_without_retry() {
    let (tool, listener) = local().await;
    let (ctx, _) = context(Ok(PermissionDecision::Allow));
    let server = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        request_body(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\n{")
            .await
            .unwrap();
        ctx.cancel.cancel();
        std::future::pending::<()>().await;
    };
    let result = timeout(Duration::from_secs(5), async {
        tokio::select! {
            _ = server => unreachable!(),
            result = tool.execute(example(), &ctx) => result,
        }
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap_err(), ToolError::Cancelled);
}

#[tokio::test]
async fn stalled_connection_is_time_bounded() {
    let (mut tool, _listener) = local().await;
    tool.test_timeout = Some(Duration::from_millis(120));
    let (ctx, _) = context(Ok(PermissionDecision::Allow));
    let failure = timeout(Duration::from_secs(5), tool.execute(example(), &ctx))
        .await
        .unwrap()
        .unwrap_err();
    assert!(matches!(failure, ToolError::Timeout(_)));
}

#[tokio::test]
async fn google_posts_only_to_the_approved_version_and_never_follows_redirects() {
    for (id, status) in [
        ("gemini-decision-1", 200),
        ("gemini-decision-2", 200),
        ("gemini-decision-2", 307),
        ("gemini-decision-2", 429),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut tool = ClassifyTool::google(KEY.into());
        tool.test_address = Some(addr);
        let mut data = example();
        if id.ends_with('1') {
            data["model"] = json!(format!("google/{id}"));
        }
        let (ctx, gate) = context(Ok(PermissionDecision::Allow));
        let body = json!({"answers":{"bug":{"type":"noul","noul":0.92,"extra":RAW}}}).to_string();
        let mut calls = 0;
        let serve = async {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                calls += 1;
                assert_eq!(calls, 1);
                {
                    let permissions = gate.requests.lock().unwrap();
                    assert_eq!(permissions.len(), 1);
                    assert_eq!(permissions[0].target, format!("classify:google/{id}"));
                    assert_eq!(permissions[0].session_id, ctx.session_id);
                    assert_eq!(permissions[0].action, PermissionAction::Subagent);
                    assert!(!format!("{permissions:?}").contains(PRIVATE));
                }
                let request = read_request(&mut socket, true).await;
                assert_eq!(
                    request,
                    json!({"model":id,"input":PRIVATE,"questions":{"bug":{"type":"noul","instructions":"Is this reproducible?"}}})
                );
                let reply=format!("HTTP/1.1 {status} Test\r\nConnection: close\r\nLocation: http://{addr}/invalid\r\nContent-Length: {}\r\n\r\n{body}",body.len());
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        };
        let result = timeout(Duration::from_secs(5), async {
            tokio::select! {out=tool.execute(data,&ctx)=>out,_=serve=>unreachable!()}
        })
        .await
        .unwrap();
        assert_eq!(calls, 1);
        for secret in [KEY, RAW, PRIVATE] {
            assert!(!format!("{result:?}").contains(secret));
        }
        if status == 200 {
            let out = result.unwrap();
            assert_eq!(out.metadata["model"], format!("google/{id}"));
            assert_eq!(out.content, "bug: true 0.9200");
        } else {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains(&format!("Google Decisions returned HTTP {status}")));
        }
    }
}

#[tokio::test]
async fn google_skip_network_on_denial_cancellation_stale_route_or_credential_input() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut tool = ClassifyTool::google(KEY.into());
    tool.test_address = Some(listener.local_addr().unwrap());
    let (ctx, gate) = context(Ok(PermissionDecision::Deny));
    let mut data = example();
    data["model"] = json!(REFERENCE);
    assert!(matches!(
        tool.execute(data, &ctx).await,
        Err(ToolError::InvalidArguments(_))
    ));
    let mut data = example();
    data["input"] = json!({"token":KEY});
    assert!(matches!(
        tool.execute(data, &ctx).await,
        Err(ToolError::InvalidArguments(_))
    ));
    assert!(gate.requests.lock().unwrap().is_empty());
    assert!(matches!(
        tool.execute(example(), &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    ctx.cancel.cancel();
    assert!(matches!(
        tool.execute(example(), &ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert_eq!(gate.requests.lock().unwrap().len(), 1);
    assert!(timeout(Duration::from_millis(30), listener.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn revoked_approval_or_changed_account_prevents_both_paid_routes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for google in [false, true] {
        for revoke in [0, 1] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut tool = if google {
                ClassifyTool::google(KEY.into())
            } else {
                ClassifyTool::new(KEY.into())
            };
            tool.test_address = Some(listener.local_addr().unwrap());
            let state = Arc::new(AtomicUsize::new(0));
            let seen = state.clone();
            let tool =
                tool.with_availability_check(move || seen.fetch_add(1, Ordering::SeqCst) < revoke);
            let (ctx, gate) = context(Ok(PermissionDecision::Allow));
            let result = tool.execute(example(), &ctx).await;
            assert!(matches!(result, Err(ToolError::Unsupported(_))));
            assert_eq!(gate.requests.lock().unwrap().len(), revoke);
            assert_eq!(state.load(Ordering::SeqCst), revoke + 1);
            assert!(timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err());
        }
    }
}
