use super::super::{
    CompletionRequest, Message, OpenAiCompatConfig, OpenAiCompatProvider, ResponseState, Role,
};
use super::*;
use futures::StreamExt;
use serde_json::json;
use uuid::Uuid;

const ROUTER: &str = "https://openrouter.ai/api/v1";
const INFERENCE: &str = "https://opencode.ai/inference/openai/v1";
const XAI: &str = "https://api.x.ai/v1";
const GROK: &str = "https://api.grok.com/v1";

fn state(provider: &str, base: &str, model: &str, sse: &str) -> ResponseState {
    let client = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: base.into(),
        api_key: "fixture-token".into(),
    })
    .with_provider_id(provider);
    let request = CompletionRequest {
        model_id: model.into(),
        system_prompt: "Test".into(),
        messages: vec![Message::text(Uuid::new_v4(), Role::User, "Hello", 1)],
        tools: Vec::new(),
        max_tokens: 256,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    };
    let (_, protocol, _) = client.prepare(&request, false).unwrap();
    let mut state = ResponseState::new(
        Box::pin(futures::stream::iter([Ok(sse.as_bytes().to_vec())])),
        "fixture-token".into(),
    );
    state.configure(&client, protocol);
    state
}

fn charge(usd: f64) -> StreamChunk {
    StreamChunk::ProviderCharge { usd }
}

#[test]
fn billing_source_requires_exact_provider_and_original_endpoint() {
    for (provider, base, source) in [
        ("openrouter", ROUTER, Source::OpenRouter),
        ("opencode", INFERENCE, Source::OpenCode),
        ("xai", XAI, Source::Xai),
        ("xai", GROK, Source::Xai),
    ] {
        for suffix in ["", "/chat/completions", "/responses"] {
            let endpoint = format!("{base}{suffix}");
            for path in [&endpoint, &format!("{endpoint}/")] {
                assert_eq!(Source::for_route(provider, path), Some(source));
                assert_eq!(Source::for_route("alias", path), None);
            }
            for malformed in [
                endpoint.replace("https:", "http:"),
                endpoint.replace("https://", "https://alias@"),
                endpoint.replace("/v1", "/extra/v1"),
                format!("{endpoint}//"),
                format!("{endpoint}?key=fake"),
                format!("{endpoint}#fragment"),
                format!("{endpoint}/../v1"),
            ] {
                assert_eq!(Source::for_route(provider, &malformed), None);
            }
        }
    }
    for (id, url) in [
        ("xai", ROUTER),
        ("openrouter", INFERENCE),
        ("opencode", XAI),
        ("openai", "https://api.openai.com/v1/responses"),
        ("openrouter", "https://openrouter.ai.invalid/api/v1"),
        ("opencode", "https://opencode.ai/inference/custom/id"),
        ("xai", "https://api.x.ai/v1/responses/chat/completions"),
        (
            "openrouter",
            "https://openrouter.ai/api/v1/chat/completions/responses",
        ),
    ] {
        assert_eq!(Source::for_route(id, url), None);
    }
}

#[test]
fn billing_ignores_estimates_breakdowns_invalid_types_and_other_units() {
    for source in [Source::OpenRouter, Source::Xai, Source::OpenCode] {
        for bad in [
            json!(null),
            json!(-1),
            json!("1.23"),
            json!("NaN"),
            json!(false),
            json!([]),
            json!({}),
        ] {
            assert_eq!(
                source.reported(&json!({"cost":bad,"cost_in_usd_ticks":bad})),
                None
            );
        }
        assert_eq!(source.reported(&json!({"cost_details":{"upstream_inference_cost":3.2},"opencode":{"list_cost":3.2}})), None);
        assert_eq!(
            source.reported(&json!({"cost":0,"cost_in_usd_ticks":0})),
            Some(charge(0.0))
        );
        assert_eq!(
            source.reported(&json!({"cost":0.0037756,"cost_in_usd_ticks":37_756_000})),
            Some(charge(0.0037756))
        );
    }
    for estimated in [json!(true), json!("false"), json!(null), json!(0)] {
        assert_eq!(
            Source::OpenCode.reported(&json!({"cost":0.3,"opencode":{"estimated":estimated}})),
            None
        );
    }
    assert_eq!(
        Source::OpenCode.reported(&json!({"cost":0.3,"opencode":{"estimated":false}})),
        Some(charge(0.3))
    );
    assert_eq!(
        Source::OpenCode.reported(&json!({"cost":0.3,"opencode":"malformed"})),
        None
    );
    assert_eq!(
        Source::OpenRouter.reported(&json!({"cost_in_usd_ticks":20})),
        None
    );
    assert_eq!(Source::Xai.reported(&json!({"cost":2})), None);
    assert_eq!(
        Source::Xai.reported(&json!({"cost_in_usd_ticks":1.25})),
        None
    );
    assert_eq!(
        Source::Xai.reported(&json!({"cost_in_usd_ticks":1})),
        Some(charge(1e-10))
    );
}

#[tokio::test]
async fn chat_charges_are_cumulative_snapshots_without_token_or_breakdown_double_counting() {
    let frames = [
        json!({"usage":{"prompt_tokens":14,"cost":0.12,"cost_in_usd_ticks":1_200_000_000,"cost_details":{"upstream_inference_cost":5.0}}}),
        json!({"choices":[{"usage":{"cost":55,"cost_in_usd_ticks":77},"finish_reason":"stop"}]}),
        json!({"usage":{"cost":"bad","cost_in_usd_ticks":-10,"completion_tokens":4}}),
        json!({"choices":[],"usage":{"cost":0.18,"cost_in_usd_ticks":1_800_000_000}}),
        json!({"choices":[],"usage":{"cost":0.0,"cost_in_usd_ticks":0,"is_byok":true}}),
    ];
    let mut sse = frames
        .iter()
        .map(|val| format!("data: {val}\n\n"))
        .collect::<String>();
    sse.push_str("data: [DONE]\n\n");
    for (id, base, model) in [
        ("openrouter", ROUTER, "openrouter/free"),
        ("opencode", INFERENCE, "big-pickle"),
        ("xai", XAI, "grok-4.7"),
    ] {
        let mut stream = state(id, base, model, &sse);
        for total in [0.12, 0.18, 0.0] {
            assert_eq!(stream.next_item().await, Some(Ok(charge(total))));
        }
        assert!(
            matches!(stream.next_item().await,Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==14 && u.output_tokens==4)
        );
        assert!(matches!(
            stream.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
        assert!(stream.next_item().await.is_none());
    }
}

#[tokio::test]
async fn charge_is_available_before_cancel_and_survives_incomplete_streams_without_counts() {
    let early = "data: {\"usage\":{\"cost\":0.095}}\n\n";
    let mut stream = state("opencode", INFERENCE, "big-pickle", early);
    stream.body = Box::pin(stream.body.chain(futures::stream::pending()));
    assert_eq!(
        futures::poll!(std::pin::pin!(stream.next_item())),
        std::task::Poll::Ready(Some(Ok(charge(0.095))))
    );
    drop(stream);
    for tail in ["", "data: {invalid}\n\n"] {
        let mut stream = state(
            "openrouter",
            ROUTER,
            "test/model",
            &format!("{early}{tail}"),
        );
        assert_eq!(stream.next_item().await, Some(Ok(charge(0.095))));
        assert!(matches!(stream.next_item().await, Some(Err(_))));
        assert!(stream.next_item().await.is_none());
    }
}

#[tokio::test]
async fn responses_charge_uses_only_terminal_usage_for_the_bound_response() {
    let created = json!({"type":"response.created","response":{"id":"r","usage":{"cost":1.05,"cost_in_usd_ticks":99}}});
    let final_usage = json!({"cost":0.23,"cost_in_usd_ticks":2_300_000_000_u64,"input_tokens":3,"output_tokens":7});
    let done = json!({"type":"response.completed","response":{"id":"r","status":"completed","output":[],"usage":final_usage}});
    let sse = format!("data: {created}\n\ndata: {done}\n\n");
    for (id, base, model) in [
        ("opencode", INFERENCE, "muse-ember-1.1-free"),
        (
            "openrouter",
            "https://openrouter.ai/api/v1/responses",
            "x-ai/grok-4",
        ),
        ("xai", "https://api.x.ai/v1/responses", "grok-4.7"),
    ] {
        let mut stream = state(id, base, model, &sse);
        assert_eq!(stream.next_item().await, Some(Ok(charge(0.23))));
        assert!(
            matches!(stream.next_item().await,Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==3 && u.output_tokens==7)
        );
        assert!(matches!(
            stream.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
        assert!(stream.next_item().await.is_none());
    }
    for id in ["r", "wrong"] {
        let failed = json!({"type":"response.failed","response":{"id":id,"error":"private","usage":final_usage}});
        let mut stream = state(
            "opencode",
            INFERENCE,
            "muse-ember-1.1-free",
            &format!("data: {created}\n\ndata: {failed}\n\n"),
        );
        if id == "r" {
            assert_eq!(stream.next_item().await, Some(Ok(charge(0.23))));
            assert!(matches!(
                stream.next_item().await,
                Some(Ok(StreamChunk::Usage(_)))
            ));
        }
        assert!(
            matches!(stream.next_item().await,Some(Err(error)) if !error.to_string().contains("private"))
        );
        assert!(stream.next_item().await.is_none());
    }
}

#[tokio::test]
async fn chat_errors_preserve_valid_charges_without_echoing_billing_payloads() {
    let mut malformed = state(
        "xai",
        XAI,
        "grok-4.7",
        "event: error\ndata: {\"usage\":\"private\"\n\n",
    );
    assert!(
        matches!(malformed.next_item().await,Some(Err(error)) if !error.to_string().contains("private"))
    );
    for header in ["event: error\n", ""] {
        let data = json!({"error":{"raw":"private"},"usage":{"cost_in_usd_ticks":777,"details":"private"}});
        let mut stream = state("xai", XAI, "grok-4.7", &format!("{header}data: {data}\n\n"));
        assert_eq!(stream.next_item().await, Some(Ok(charge(777.0 / 1e10))));
        assert!(
            matches!(stream.next_item().await,Some(Err(error)) if !error.to_string().contains("private"))
        );
        assert!(stream.next_item().await.is_none());
    }
}

#[tokio::test]
async fn provider_aliases_and_overrides_keep_only_usage_despite_spoofed_totals() {
    let usage = json!({"cost":0.1,"cost_in_usd_ticks":10,"prompt_tokens":5,"input_tokens":5});
    let chat = json!({"model":"grok-4.7","provider":"xai","usage":usage,"choices":[]});
    let response = json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":usage}});
    for (id, base) in [
        ("alias", ROUTER),
        ("openrouter", "https://openrouter.ai/api/v1//"),
        ("xai", "https://proxy.invalid/chat/completions"),
        ("openai", "https://api.openai.com/v1/responses"),
        ("opencode", "https://proxy.invalid/responses"),
        ("alias", "https://api.x.ai/v1/responses"),
    ] {
        let sse = if base.ends_with("/responses") {
            format!("data: {response}\n\n")
        } else {
            format!("data: {chat}\n\ndata: [DONE]\n\n")
        };
        let mut stream = state(id, base, "grok-4.7", &sse);
        assert!(
            matches!(stream.next_item().await,Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==5)
        );
        assert!(matches!(
            stream.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
        assert!(stream.next_item().await.is_none());
    }
}

const VERCEL: &str = "https://ai-gateway.vercel.sh/v1";
const GATEWAY_MODEL: &str = "google/gemini-4-neon-fast";

fn terminal(gateway: Value) -> Value {
    json!({"choices":[{"index":0,"finish_reason":"stop","delta":{"provider_metadata":{"gateway":gateway}}}]})
}

#[tokio::test]
async fn vercel_final_gateway_bill_wins_over_same_frame_and_trailing_usage() {
    for suffix in ["", "/", "/chat/completions", "/chat/completions/"] {
        let mut last = terminal(json!({
            "gatewayCost":"0.003102","marketCost":"100","surchargeCost":"0.000102",
            "cost":"0.003","reportingTagWriteCost":"0.000102",
            "routing":{"gatewayCost":"500"}
        }));
        last["usage"] = json!({"cost":0.003,"prompt_tokens":30});
        let after =
            json!({"choices":[],"usage":{"cost":0.003,"market_cost":700,"completion_tokens":7}});
        let sse = format!("data: {last}\n\ndata: {after}\n\ndata: [DONE]\n\n");
        let mut s = state("vercel", &format!("{VERCEL}{suffix}"), GATEWAY_MODEL, &sse);
        assert_eq!(s.next_item().await, Some(Ok(charge(0.003102))));
        assert!(
            matches!(s.next_item().await,Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==30 && u.output_tokens==7)
        );
        assert!(matches!(
            s.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
        assert!(s.next_item().await.is_none());
    }
}

#[tokio::test]
async fn vercel_early_usage_survives_cancellation_and_yields_to_final_totals_including_zero() {
    let early = "data: {\"choices\":[],\"usage\":{\"cost\":0.1,\"market_cost\":1}}\n\n";
    let mut s = state("vercel", VERCEL, GATEWAY_MODEL, early);
    s.body = Box::pin(s.body.chain(futures::stream::pending()));
    assert_eq!(
        futures::poll!(std::pin::pin!(s.next_item())),
        std::task::Poll::Ready(Some(Ok(charge(0.1))))
    );
    drop(s);
    for (gateway, total) in [
        (json!({"cost":"0.125","marketCost":"2"}), 0.125),
        (
            json!({"cost":"0.125","surchargeCost":"0.03125","zeroDataRetentionCost":"0.03125"}),
            0.15625,
        ),
        (json!({"gatewayCost":"0","marketCost":"3.0"}), 0.0),
    ] {
        let last = terminal(gateway);
        let sse = format!("{early}data: {last}\n\n{early}data: [DONE]\n\n");
        let mut s = state("vercel", VERCEL, GATEWAY_MODEL, &sse);
        assert_eq!(s.next_item().await, Some(Ok(charge(0.1))));
        assert_eq!(s.next_item().await, Some(Ok(charge(total))));
        assert!(matches!(
            s.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
        assert!(s.next_item().await.is_none());
    }
}

#[tokio::test]
async fn vercel_rejects_untrusted_routes_unfinished_metadata_and_bad_money() {
    let last = terminal(json!({"gatewayCost":"12"}));
    let sse = format!("data: {last}\n\ndata: [DONE]\n\n");
    for (id, base) in [
        ("alias", VERCEL),
        ("vercel", "https://ai-gateway.vercel.sh/v1//"),
        ("vercel", "https://proxy.invalid/v1"),
        (
            "vercel",
            "https://ai-gateway.vercel.sh/v1/chat/completions//",
        ),
        ("openrouter", ROUTER),
    ] {
        let mut s = state(id, base, GATEWAY_MODEL, &sse);
        assert!(matches!(
            s.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
    }
    assert!(Chat::for_route(
        "vercel",
        &format!("{VERCEL}/responses"),
        &super::super::Protocol::Chat
    )
    .is_none());
    let mut pending = last.clone();
    pending["choices"][0]["finish_reason"] = Value::Null;
    let market = json!({"usage":{"cost":"14","market_cost":6},"provider_metadata":{"gateway":{"gatewayCost":"81"}}});
    for gateway in [
        json!({"marketCost":"99","routing":{"cost":"1"}}),
        json!({"gatewayCost":99,"cost":"1"}),
        json!({"gatewayCost":"-0.05","cost":"2"}),
        json!({"cost":"0.05","surchargeCost":null}),
        json!({"cost":"0.05","reportingTagWriteCost":"1"}),
        json!({"surchargeCost":"4"}),
        json!({"cost":" -3.0 "}),
        json!({"gatewayCost":"NaN"}),
        json!({"gatewayCost":"0.5e-7"}),
        json!({"gatewayCost":"0.4.7"}),
        json!({"gatewayCost":"1."}),
        json!({"gatewayCost":"9".repeat(65)}),
    ] {
        let last = terminal(gateway);
        let sse = format!("data: {pending}\n\ndata: {market}\n\ndata: {last}\n\ndata: [DONE]\n\n");
        let mut s = state("vercel", VERCEL, GATEWAY_MODEL, &sse);
        assert!(
            matches!(s.next_item().await, Some(Ok(StreamChunk::Done { .. }))),
            "{sse}"
        );
    }
}

#[tokio::test]
async fn vercel_choice_and_error_frames_cannot_spoof_terminal_metadata_or_leak_it() {
    for key in ["named", "error", "index", "multiple", "nested"] {
        let mut frame = terminal(json!({"gatewayCost":"12","generationId":"private"}));
        let mut header = "";
        match key {
            "named" => header = "event: error\n",
            "error" => frame["error"] = json!({"message":"private"}),
            "index" => frame["choices"][0]["index"] = json!(2),
            "multiple" => frame["choices"]
                .as_array_mut()
                .unwrap()
                .push(json!({"index":1})),
            _ => frame["choices"][0]["delta"]["error"] = json!({"message":"private"}),
        }
        frame["usage"] = json!({"cost":0.012});
        let mut s = state(
            "vercel",
            VERCEL,
            GATEWAY_MODEL,
            &format!("{header}data: {frame}\n\ndata: [DONE]\n\n"),
        );
        assert_eq!(s.next_item().await, Some(Ok(charge(0.012))));
        assert!(
            matches!(s.next_item().await,Some(Err(error)) if !error.to_string().contains("private"))
        );
        assert!(s.next_item().await.is_none());
    }
}

#[tokio::test]
async fn vercel_malformed_bills_do_not_enable_subtotal_fallback_or_replace_a_good_total() {
    for bill in [
        json!({"gatewayCost":false}),
        json!({"surchargeCost":"0.02"}),
        json!({"cost":"1","zeroDataRetentionCost":"0.05"}),
    ] {
        let mut broken = terminal(bill);
        broken["usage"] = json!({"cost":1});
        let sse =
            format!("data: {broken}\n\ndata: {{\"usage\":{{\"cost\":1}}}}\n\ndata: [DONE]\n\n");
        let mut s = state("vercel", VERCEL, GATEWAY_MODEL, &sse);
        assert!(matches!(
            s.next_item().await,
            Some(Ok(StreamChunk::Done { .. }))
        ));
    }
    let good = terminal(json!({"gatewayCost":"0.11"}));
    let partial = terminal(json!({"cost":"0.1"}));
    let sse = format!("data: {good}\n\ndata: {partial}\n\ndata: [DONE]\n\n");
    let mut s = state("vercel", VERCEL, GATEWAY_MODEL, &sse);
    assert_eq!(s.next_item().await, Some(Ok(charge(0.11))));
    assert!(matches!(
        s.next_item().await,
        Some(Ok(StreamChunk::Done { .. }))
    ));
}
