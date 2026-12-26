use super::*;
use crate::response_error::Media;
use futures::StreamExt;
use opencode_core::StreamChunk;
use tokio::net::TcpListener;

fn direct(base: &str) -> OpenAiCompatProvider {
    adapter(base, "fake-key").with_provider_id("xai")
}

fn model() -> ModelSpec {
    serde_json::from_value(
        json!({"provider":"xai","id":GROK_MODEL,"context_window":500000,"max_output":500000}),
    )
    .unwrap()
}

fn response() -> Value {
    json!({
        "object":"response.compaction","model":GROK_MODEL,
        "id":"cmp_001","created_at":1748895600,
        "output":[{"type":"compaction","id":"cmp_001","encrypted_content":PRIVATE}],
        "usage":{"input_tokens":12000,"output_tokens":800,"output_tokens_details":{"reasoning_tokens":240},"total_tokens":12800}
    })
}

#[test]
fn grok_routes_preserve_chat_and_require_the_configured_direct_host_and_exact_model() {
    let (boundary, mut req) = request();
    req.model_id = GROK_MODEL.into();
    for (base, route) in [
        ("https://api.x.ai/v1", XAI),
        ("https://api.grok.com/v1", GROK),
    ] {
        let client = direct(base);
        let (url, _, chat) = client.prepare(&req, false).unwrap();
        assert_eq!(url, format!("{base}/chat/completions"));
        assert_eq!(chat["model"], GROK_MODEL);
        assert!(chat.get("messages").is_some());
        for accepted in [base, route, &format!("{base}/"), &format!("{route}/")] {
            let provider = direct(accepted);
            assert_eq!(provider.compaction_route(GROK_MODEL), Some(route));
            let (_, body) = provider.compact_request(&req, boundary).unwrap();
            assert_eq!(
                body,
                json!({"model":GROK_MODEL,"input":[{"role":"user","content":"keep the task"}]})
            );
        }
        for id in ["grok-4.6", "grok-4.7-preview", "xai/grok-4.7", "gpt-5.4"] {
            assert!(client.native_compactor(id).is_none());
        }
        for denied in [
            adapter(base, "public").with_provider_id("xai"),
            adapter(base, "  ").with_provider_id("xai"),
            adapter(base, "fake-key"),
            direct(&format!("{base}/chat/completions")),
            direct(&format!("{route}?via=proxy")),
            direct(&format!("{base}//")),
            direct("https://example.invalid/v1/responses"),
            direct(base).with_model_aliases(&[(GROK_MODEL.to_owned(), "other".into())].into()),
        ] {
            assert!(denied.native_compactor(GROK_MODEL).is_none());
            assert!(denied.compact_request(&req, boundary).is_err());
        }
    }
}

#[tokio::test]
async fn grok_standalone_window_and_stateless_continuation_keep_one_authenticated_item() {
    let client = direct("https://api.x.ai/v1");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(roundtrip::serve_window(listener, false, response()));
    let (boundary, mut req) = request();
    req.model_id = GROK_MODEL.into();
    let (scope, compact) = client.compact_request(&req, boundary).unwrap();
    let result = client
        .send_compact(&format!("{base}/v1/responses/compact"), &compact)
        .await
        .unwrap();
    let totals = Accounting::default();
    let history = req.messages.clone();
    let canonical = [&history[0]];
    let model = model();
    let events = EventBus::new(16);
    let state = {
        let mut meter = AuxiliaryMeter::new(
            boundary.session_id,
            AuxiliaryKind::Compaction,
            &model,
            &client,
            &totals,
            &events,
        );
        finish(XAI, &scope, boundary, &canonical, result, &mut meter).unwrap()
    };
    let window = NativeCheckpoint { boundary, state };
    assert!(client.accepts_checkpoint(GROK_MODEL, &window, &canonical));
    let mut changed = history[0].clone();
    changed.parts = vec![MessagePart::text("different")];
    assert!(!client.accepts_checkpoint(GROK_MODEL, &window, &[&changed]));
    req.messages = vec![
        marker(&window),
        Message::text(boundary.session_id, Role::User, "continue", 3),
    ];
    let (url, protocol, body) = client.prepare(&req, false).unwrap();
    assert_eq!(url, XAI);
    assert!(protocol.private_history(&body).is_some());
    assert_eq!(
        body["input"],
        json!([response()["output"][0],{"role":"user","content":"continue"}])
    );
    assert_eq!(body["instructions"], "instructions");
    assert_eq!(body["tools"][0]["name"], "read");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert!(body.get("previous_response_id").is_none());
    assert!(body.get("conversation").is_none());
    let stream = client
        .send_attempt(
            client.client.as_ref().unwrap(),
            &format!("{base}/v1/responses"),
            &body,
        )
        .await
        .unwrap();
    let chunks: Vec<_> = client
        .response_stream(stream, protocol, Media::None, true)
        .collect()
        .await;
    assert!(chunks
        .iter()
        .any(|item| matches!(item,Ok(StreamChunk::TextDelta(t)) if t=="continued successfully")));
    assert!(
        matches!(chunks.last(),Some(Ok(StreamChunk::Done{stop_reason})) if stop_reason=="stop")
    );
    assert_eq!(server.await.unwrap(), vec![compact, body]);
    let rows = totals.0.lock().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].usage.input_tokens, 12000);
    assert_eq!(rows[0].usage.output_tokens, 800);
    drop(rows);

    for other in [
        adapter("https://api.x.ai/v1", "switched").with_provider_id("xai"),
        direct("https://api.grok.com/v1"),
        direct("https://example.invalid/v1"),
        adapter(ROUTE, "fake-key"),
    ] {
        assert!(!other.accepts_checkpoint(GROK_MODEL, &window, &canonical));
        assert!(other.prepare(&req, false).is_err());
    }
    let mut edited = window.clone();
    edited.state.data["output"][0]["encrypted_content"] = "changed".into();
    req.messages[0] = marker(&edited);
    assert!(client.prepare(&req, false).is_err());
}

#[test]
fn invalid_grok_windows_still_account_for_the_call_and_never_echo_payloads() {
    let client = direct(GROK);
    let (boundary, mut req) = request();
    req.model_id = GROK_MODEL.into();
    let model = model();
    let events = EventBus::new(16);
    let totals = Accounting::default();
    let (scope, _) = client.compact_request(&req, boundary).unwrap();
    for case in 0..5 {
        let mut reply = response();
        match case {
            0 => reply["output"] = output(),
            1 => reply["model"] = "other".into(),
            2 => reply["output"][0]["id"] = "".into(),
            3 => reply["output"][0]["encrypted_content"] = Value::Null,
            _ => reply["error"] = PRIVATE.into(),
        }
        let mut meter = AuxiliaryMeter::new(
            boundary.session_id,
            AuxiliaryKind::Compaction,
            &model,
            &client,
            &totals,
            &events,
        );
        let error = finish(
            GROK,
            &scope,
            boundary,
            &[&req.messages[0]],
            reply,
            &mut meter,
        )
        .unwrap_err();
        assert!(!error.to_string().contains(PRIVATE));
    }
    assert_eq!(totals.0.lock().unwrap().len(), 5);
}
