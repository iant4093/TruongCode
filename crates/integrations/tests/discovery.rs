//! Exercise the public preview with a real loopback listener and fake keys.
use opencode_core::ReasoningEffort;
use opencode_integrations::config::discovery::{discover, DiscoveryError, Format, Source};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

#[path = "discovery/ollama.rs"]
mod ollama;

fn reply(status: u16, body: impl ToString) -> String {
    let body = body.to_string();
    format!("HTTP/1.1 {status} Status\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{body}",body.len())
}

fn lmstudio() -> Format {
    serde_json::from_str(r#""lmstudio""#).unwrap()
}

#[tokio::test]
async fn lmstudio_projects_only_chat_fields_and_the_smallest_loaded_context() {
    let list = json!({"models":[
        {"type":"llm","key":"org/model@q4","display_name":"PRIVATE","architecture":"PRIVATE",
            "loaded_instances":[{"config":{"context_length":32768}},{"config":{"context_length":16384}}],
            "max_context_length":262144,"capabilities":{"vision":true,"trained_for_tool_use":true},
            "upstream":"PRIVATE","model":"PRIVATE","supports_pdf_input":true,
            "supports_reasoning":true,"max_output_tokens":900,"pricing":{"prompt":"0.5"}},
        {"type":"llm","key":"unloaded","loaded_instances":[],"max_context_length":131072,
            "capabilities":{"vision":false,"trained_for_tool_use":false}},
        {"type":"decision","key":"decision","has_vision_adapter":true},
        {"type":"embedding","key":"embedding"},
        {"type":"llm","key":"secret-FAKE-KEY"},
        {"type":"llm","key":"sk-danger"},
        {"type":"llm","key":"bad\nidentifier"},
        {"type":"llm","key":"mixed","loaded_instances":[],"max_context_length":2000},
        {"type":"embedding","key":"mixed"}
    ], "next":"https://example.invalid", "apiKey":"PRIVATE"});
    let (base, task) = mock(vec![reply(200, list)]).await;
    let result = discover(
        &format!("{base}/proxy/tenant-1/v1/"),
        lmstudio(),
        Some("FAKE-KEY"),
    )
    .await
    .unwrap();
    let requests = task.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /proxy/tenant-1/api/v1/models HTTP/1.1\r\n"));
    assert!(requests[0]
        .to_ascii_lowercase()
        .contains("authorization: bearer fake-key\r\n"));
    assert_eq!(serde_json::to_value(result.source).unwrap(), "lmstudio");
    assert_eq!(result.omitted, 7);
    assert_eq!(result.models.len(), 2);
    let active = &result.models[0];
    assert_eq!(active.id, "org/model@q4");
    assert!(result.models.iter().all(|model| model.max_input.is_none()));
    assert_eq!(
        (active.context_window, active.tools, active.vision),
        (Some(16384), Some(true), Some(true))
    );
    assert_eq!(
        (
            active.upstream.as_deref(),
            active.max_output,
            active.reasoning,
            active.pdf
        ),
        (None, None, None, None)
    );
    assert_eq!(
        (active.input_cost_per_mtok, active.output_cost_per_mtok),
        (None, None)
    );
    assert!(active.efforts.is_none());
    let idle = &result.models[1];
    assert_eq!(
        (idle.context_window, idle.tools, idle.vision),
        (Some(131072), Some(false), Some(false))
    );
    for secret in [
        "PRIVATE",
        "FAKE-KEY",
        "sk-danger",
        "identifier",
        "example.invalid",
    ] {
        assert!(!serde_json::to_string(&result).unwrap().contains(secret));
    }
}

#[tokio::test]
async fn lmstudio_requires_an_explicit_unambiguous_loopback_chat_base() {
    // An invalid key ensures even a validation regression cannot contact
    // an external host. Endpoint validation must run before key validation.
    for raw in [
        "http://localhost",
        "http://localhost/",
        "http://localhost//v1",
        "http://127.0.0.1/prefix//v1",
        "http://localhost/v1//",
        "http://localhost/api/v1",
        "http://localhost/team/API/v1",
        "http://localhost/v1/v1",
        "http://localhost/v10",
        "http://localhost/v1/chat/completions",
        "http://localhost/v1/responses",
        "http://localhost/V1",
        "http://localhost/../v1",
        "http://localhost/%2e/v1",
        "http://localhost/%2F/v1",
        "http://localhost/team;name/v1",
        "http://localhost/v1?key=x",
        "http://localhost/v1#ref",
        "http://localhost:0/v1",
        "http://localhost:65536/v1",
        "http://localhost:012345/v1",
        "http://user@localhost/v1",
        "http://localhost@other.test/v1",
        "https://other.test/v1",
        "https://localhost.example/v1",
        "https://127.0.0.1.example/v1",
        "https://192.168.0.5/v1",
        "https://[::2]/v1",
        "http://2130706433/v1",
        "http://127.1/v1",
        "http://0177.0.0.1/v1",
        "http://0x7f000001/v1",
        "http://localhost/v1 ",
        "file:///localhost/v1",
    ] {
        assert_eq!(
            discover(raw, lmstudio(), Some("bad\nkey")).await,
            Err(DiscoveryError::LocalEndpoint),
            "{raw}"
        );
        assert_eq!(
            discover(raw, Format::Ollama, Some("bad\nkey")).await,
            Err(DiscoveryError::LocalEndpoint),
            "{raw}"
        );
    }
    for raw in [
        "http://localhost/v1",
        "https://LOCALHOST:01234/v1/",
        "http://127.0.1.9:65535/a_-.~/v1",
        "http://[::1]:1234/v1",
        "https://[::1]/v1/",
    ] {
        assert_eq!(
            discover(raw, lmstudio(), Some("bad\nkey")).await,
            Err(DiscoveryError::Credential),
            "{raw}"
        );
        assert_eq!(
            discover(raw, Format::Ollama, Some("bad\nkey")).await,
            Err(DiscoveryError::AnonymousOnly),
            "{raw}"
        );
    }
}

#[tokio::test]
async fn lmstudio_omits_uncertain_limits_and_coalesces_duplicate_reports() {
    let list = json!({"models":[
        {"type":"llm","key":"a","max_context_length":131072,
            "loaded_instances":[{"config":{"context_length":16384}},{"config":{"context_length":"8192"}}],
            "capabilities":{"vision":"yes","trained_for_tool_use":1}},
        {"type":"llm","key":"b","max_context_length":0,"loaded_instances":[]},
        {"type":"llm","key":"c","max_context_length":8192,"loaded_instances":[{"config":{"context_length":16384}}],
            "capabilities":{"vision":true,"trained_for_tool_use":true}},
        {"type":"llm","key":"c","max_context_length":4096,"loaded_instances":[],
            "capabilities":{"vision":true,"trained_for_tool_use":false}},
        {"type":"llm","key":"d","max_context_length":262144},
        {"type":"llm","key":"e","max_context_length":2048,"loaded_instances":[{"config":{"context_length":8192}}]}
    ]});
    let (base, task) = mock(vec![reply(200, list)]).await;
    let result = discover(&format!("{base}/v1"), lmstudio(), None)
        .await
        .unwrap();
    let requests = task.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /api/v1/models HTTP/1.1"));
    assert!(!requests[0].to_ascii_lowercase().contains("authorization:"));
    assert_eq!(result.omitted, 1);
    assert_eq!(
        result
            .models
            .iter()
            .map(|m| m.context_window)
            .collect::<Vec<_>>(),
        [None, None, Some(4096), None, Some(2048)]
    );
    assert_eq!(
        (result.models[0].vision, result.models[0].tools),
        (None, None)
    );
    assert_eq!(
        (result.models[2].vision, result.models[2].tools),
        (Some(true), Some(false))
    );
}

#[tokio::test]
async fn lmstudio_has_no_pagination_redirect_or_fallback_and_keeps_shared_bounds() {
    for (raw, error) in [
        (reply(200,json!({"data":[{"id":"private"}]})), DiscoveryError::InvalidList),
        (reply(200,json!({"models":[],"has_more":true,"last_id":"private"})),DiscoveryError::InvalidList),
        (reply(200,json!({"models":[],"next_page_token":"private"})),DiscoveryError::InvalidList),
        (reply(200,json!({"models":vec![json!({"type":"llm","key":"a"});4097]})), DiscoveryError::TooLarge),
        ("HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\nConnection: close\r\n\r\n".into(),DiscoveryError::TooLarge),
        ("HTTP/1.1 307 Redirect\r\nConnection: close\r\nLocation: /private\r\nContent-Length: 0\r\n\r\n".into(), DiscoveryError::Redirect),
        (reply(401,"private"),DiscoveryError::Denied(401)),
        (reply(404,"private"),DiscoveryError::Status(404)),
    ] {
        let (base, task) = mock(vec![raw]).await;
        let got = discover(&format!("{base}/v1"), lmstudio(), Some("secret-key")).await.unwrap_err();
        assert_eq!(got,error);
        assert!(!format!("{got:?} {got}").contains("private"));
        assert_eq!(task.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn openai_vllm_context_is_a_typed_owner_specific_fallback_only() {
    let list = json!({"data":[
        {"id":"a","owned_by":"vllm","max_model_len":65536},
        {"id":"b","owned_by":"vllm","max_model_len":65536,"max_input_tokens":4096},
        {"id":"c","owned_by":"vllm","max_model_len":65536,"context_length":8192},
        {"id":"d","owned_by":"other","max_model_len":65536},
        {"id":"e","max_model_len":65536},
        {"id":"f","owned_by":"vllm","max_model_len":0},
        {"id":"g","owned_by":"vllm","max_model_len":"8192"},
        {"id":"h","owned_by":"vllm","max_model_len":4294967296u64}
    ]});
    let (base, task) = mock(vec![reply(200, list)]).await;
    let result = discover(&format!("{base}/v1"), Format::OpenAi, None)
        .await
        .unwrap();
    let requests = task.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /v1/models HTTP/1.1"));
    assert_eq!(result.source, Source::Models);
    assert_eq!(
        result
            .models
            .iter()
            .map(|m| m.context_window)
            .collect::<Vec<_>>(),
        [
            Some(65536),
            Some(4096),
            Some(8192),
            None,
            None,
            None,
            None,
            None
        ]
    );
    assert!(result
        .models
        .iter()
        .all(|m| m.max_output.is_none() && m.tools.is_none() && m.vision.is_none()));
    for model in &result.models {
        assert_eq!(model.max_input, (model.id == "b").then_some(4096));
    }
}

#[tokio::test]
async fn vllm_rust_frontend_uses_total_context_without_guessing_features_or_accepting_lookalikes() {
    let list = json!({"data":[
        {"id":"a","owned_by":"vllm-frontend-rs","max_model_len":32768},
        {"id":"b","owned_by":"vllm-frontend-rs","max_model_len":65536,"context_length":8192},
        {"id":"c","owned_by":"vllm-frontend-rs","max_model_len":65536,"max_input_tokens":4096},
        {"id":"d","owned_by":"vllm-frontend-rs","max_model_len":4096},
        {"id":"d","owned_by":"vllm","max_model_len":16384},
        {"id":"e","owned_by":"vllm-frontend-rs-test","max_model_len":32768},
        {"id":"f","owned_by":"VLLM-frontend-rs","max_model_len":32768},
        {"id":"g","owned_by":"vllm-frontend-rs","max_model_len":"32768"},
        {"id":"h","owned_by":"vllm-frontend-rs","max_model_len":0},
        {"id":"i","owned_by":"vllm-frontend-rs","max_model_len":null},
        {"id":"j","owned_by":["vllm-frontend-rs"],"max_model_len":32768},
        {"id":"k","owned_by":"vllm-frontend-rs","max_model_len":4294967296u64},
        {"id":"text-embedding-3-small","owned_by":"vllm-frontend-rs","max_model_len":32768}
    ]});
    let (base, task) = mock(vec![reply(200, list)]).await;
    let result = discover(&format!("{base}/v1"), Format::OpenAi, None)
        .await
        .unwrap();
    let requests = task.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /v1/models HTTP/1.1"));
    assert_eq!(result.source, Source::Models);
    assert_eq!(result.omitted, 2);
    assert_eq!(
        result
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.context_window))
            .collect::<Vec<_>>(),
        [
            ("a", Some(32768)),
            ("b", Some(8192)),
            ("c", Some(4096)),
            ("d", Some(4096)),
            ("e", None),
            ("f", None),
            ("g", None),
            ("h", None),
            ("i", None),
            ("j", None),
            ("k", None)
        ]
    );
    for model in &result.models {
        assert_eq!(model.max_input, (model.id == "c").then_some(4096));
        assert!(model.max_output.is_none() && model.tools.is_none() && model.vision.is_none());
    }
}

#[tokio::test]
async fn openai_projects_only_explicit_positive_input_counts_without_clipping_other_limits() {
    let invalid = json!([0, -1, 0.5, 42.0, "8192", false, {}, [], 4294967296u64, null]);
    let mut rows = vec![
        json!({"id":"a","context_length":4096,"max_input_tokens":u32::MAX}),
        json!({"id":"b","max_input_tokens":1}),
        json!({"id":"c","max_output_tokens":8192}),
    ];
    for (index, value) in invalid.as_array().unwrap().iter().enumerate() {
        rows.push(
            json!({"id":format!("invalid-{index}"),"context_length":131072,
            "max_input_tokens":value,"max_output_tokens":16384}),
        );
    }
    let (base, task) = mock(vec![reply(200, json!({"data":rows}))]).await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(task.await.unwrap().len(), 1);
    assert_eq!(result.models.len(), rows.len());
    let models = &result.models;
    assert_eq!(models[0].max_input, Some(u32::MAX));
    assert_eq!(models[0].context_window, Some(4096));
    assert_eq!(models[1].max_input, Some(1));
    assert_eq!(models[1].context_window, Some(1));
    assert_eq!(models[2].max_output, Some(8192));
    assert_eq!(models[2].context_window, None);
    for model in &models[2..] {
        assert_eq!(model.max_input, None);
        assert!(serde_json::to_value(model)
            .unwrap()
            .get("maxInput")
            .is_none());
    }
    for model in &models[3..] {
        assert_eq!(model.context_window, Some(131072));
        assert_eq!(model.max_output, Some(16384));
    }
}

#[tokio::test]
async fn duplicate_deployments_across_pages_keep_each_smallest_known_limit() {
    let first = json!({"data":[
        {"id":"shared","context_length":98304,"max_input_tokens":16384,"max_output_tokens":8192},
        {"id":"shared","context_length":131072,"max_input_tokens":8192,"max_output_tokens":32768}
    ],"has_more":true,"last_id":"page-two"});
    let second = json!({"data":[
        {"id":"shared","context_length":131072,"max_input_tokens":0,"max_output_tokens":4096},
        {"id":"shared","context_length":131072}
    ]});
    let (base, task) = mock(vec![reply(200, first), reply(200, second)]).await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(task.await.unwrap().len(), 2);
    assert_eq!(result.omitted, 3);
    assert_eq!(result.models.len(), 1);
    let model = &result.models[0];
    assert_eq!(model.context_window, Some(98304));
    assert_eq!(model.max_input, Some(8192));
    assert_eq!(model.max_output, Some(4096));
    assert_eq!(model.input_cost_per_mtok, None);
    assert_eq!(model.tools, None);
}

async fn mock(replies: Vec<String>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in replies {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                let mut bytes = [0; 2048];
                let n = stream.read(&mut bytes).await.unwrap();
                assert_ne!(n, 0);
                raw.extend_from_slice(&bytes[..n]);
                assert!(raw.len() < 32768);
            }
            requests.push(String::from_utf8(raw).unwrap());
            stream.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    (base, task)
}

#[tokio::test]
async fn openai_keeps_exact_ids_discards_non_chat_and_projects_no_provider_secrets() {
    let list = json!({"data":[
      {"id":"vendor/chat:stable","model":"public/alias","max_input_tokens":65536,"max_output_tokens":4096,
       "secret":"never echo","litellm_params":{"api_key":"never echo"},"supports_vision":true},
      {"id":"text-embedding-3-large"},{"id":"whisper-1"},{"id":"tts-1"},{"id":"dall-e-3"},
      {"id":"unrelated","mode":"rerank"},{"id":"chat\ninjected"},{"id":"secret-Fake_Key_X"},
      {"id":"sk-ignoreme"},{"id":"\u{202e}fake"},{"id":"custom/聊天-v2","model":"Fake_Key_X"},
      {"id":"no-tools","supports_function_calling":false},
      {"id":"not-a-chat","architecture":{"output_modalities":["image"]}},
      {"id":"fake?auth=bad"},{"id":"https://example.com/key"},
      {"id":"gpt-test","architecture":{"output_modalities":["text"],"input_modalities":["text","image","file"]},
       "supported_parameters":["tools","reasoning"],"pricing":{"prompt":"0.000001","completion":"0.000004"}}
    ]});
    let (base, task) = mock(vec![reply(200, list)]).await;
    let result = discover(
        &format!("{base}/org/v1/"),
        Format::OpenAi,
        Some("Fake_Key_X"),
    )
    .await
    .unwrap();
    let requests = task.await.unwrap();
    assert!(requests[0].starts_with("GET /org/v1/models HTTP/1.1"));
    assert!(requests[0]
        .to_lowercase()
        .contains("authorization: bearer fake_key_x\r\n"));
    assert_eq!(result.source, Source::Models);
    assert_eq!(result.models.len(), 4);
    assert_eq!(result.omitted, 12);
    let serialized = serde_json::to_string(&result).unwrap();
    for needle in [
        "never echo",
        "Fake_Key_X",
        "sk-ignoreme",
        "injected",
        "secret",
        "https://",
    ] {
        assert!(!serialized.contains(needle), "{serialized}");
    }
    let model = &result.models[3];
    assert_eq!(model.id, "vendor/chat:stable");
    assert_eq!(model.upstream.as_deref(), Some("public/alias"));
    assert_eq!(
        (model.context_window, model.max_output),
        (Some(65536), Some(4096))
    );
    assert_eq!(model.vision, Some(true));
    assert_eq!(model.tools, None);
    assert_eq!(result.models[0].id, "custom/聊天-v2");
    let router = &result.models[1];
    assert_eq!(router.id, "gpt-test");
    assert_eq!(
        (router.vision, router.tools, router.pdf),
        (Some(true), Some(true), Some(true))
    );
    assert_eq!(
        (router.input_cost_per_mtok, router.output_cost_per_mtok),
        (Some(1.0), Some(4.0))
    );
    assert_eq!(result.models[2].tools, Some(false));
}

#[tokio::test]
async fn litellm_conservatively_groups_deployments_but_preserves_the_gateway_alias() {
    for suffix in ["/group", "/group/v1/"] {
        let list = json!({"data":[
            {"model_name":"quick","litellm_params":{"model":"vendor/code-1","api_key":"sk-do-not-copy"},
             "model_info":{"mode":"chat","max_input_tokens":8000,"max_output_tokens":3000,
                "supports_function_calling":true,"supports_vision":true,"supports_pdf_input":true,
                "supports_reasoning":true,"reasoning_effort_levels":["low","default","high","persistent","max","max"],
                "input_cost_per_token":0.000003,"output_cost_per_token":0.000007}},
            {"model_name":"quick","litellm_params":{"model":"vendor/code-1"},
             "model_info":{"mode":"responses","max_input_tokens":6000,"max_output_tokens":4000,
                "supports_function_calling":false,"supports_vision":true,
                "supports_reasoning":true,"reasoning_effort_levels":["max","default","high","persistent"],
                "input_cost_per_token":0.000003,"output_cost_per_token":0.000004}},
            {"model_name":"mixed","model_info":{"mode":"embedding"}},
            {"model_name":"mixed","model_info":{"mode":"chat"}},
            {"model_name":"mixed2","model_info":{"mode":"chat"}},
            {"model_name":"mixed2","model_info":{"mode":"audio_transcription"}}
        ]});
        let (base, task) = mock(vec![reply(200, list)]).await;
        let result = discover(&format!("{base}{suffix}"), Format::LiteLlm, None)
            .await
            .unwrap();
        let requests = task.await.unwrap();
        assert!(requests[0].starts_with("GET /group/v1/model/info "));
        assert!(!requests[0].to_lowercase().contains("authorization:"));
        assert_eq!(result.source, Source::ModelInfo);
        assert_eq!(result.omitted, 5);
        assert_eq!(result.models.len(), 1);
        let model = &result.models[0];
        assert_eq!(model.id, "quick");
        assert_eq!(model.upstream.as_deref(), Some("vendor/code-1"));
        assert_eq!(model.max_input, Some(6000));
        assert_eq!(
            (model.context_window, model.max_output),
            (Some(6000), Some(3000))
        );
        assert_eq!(
            (model.tools, model.vision, model.pdf),
            (Some(false), Some(true), None)
        );
        assert_eq!(
            model.efforts,
            Some(vec![ReasoningEffort::High, ReasoningEffort::Max])
        );
        assert_eq!(
            (model.input_cost_per_mtok, model.output_cost_per_mtok),
            (Some(3.0), None)
        );
        assert!(!format!("{result:?}").contains("sk-do-not-copy"));
    }
}

#[tokio::test]
async fn restricted_gateway_keys_can_use_a_plain_list_on_the_same_origin() {
    for status in [401, 403, 404, 405] {
        let (base, task) = mock(vec![
            reply(status, "sensitive diagnostic"),
            reply(
                200,
                json!({"data":[{"id":"team/model","max_input_tokens":2048}]}),
            ),
        ])
        .await;
        let result = discover(
            &format!("{base}/gateway/v1"),
            Format::LiteLlm,
            Some("fake-token"),
        )
        .await
        .unwrap();
        assert_eq!(result.source, Source::Fallback);
        assert_eq!(result.models[0].id, "team/model");
        assert_eq!(result.models[0].max_input, Some(2048));
        let requests = task.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("GET /gateway/v1/model/info "));
        assert!(requests[1].starts_with("GET /gateway/v1/models "));
        assert!(requests.iter().all(|r| r
            .to_lowercase()
            .contains("authorization: bearer fake-token\r\n")));
    }
    let (base, task) = mock(vec![reply(200, json!({"data":[{"id":"alpha"}]}))]).await;
    let result = discover(&base, Format::LiteLlm, None).await.unwrap();
    assert_eq!(result.source, Source::Fallback);
    assert_eq!(result.models[0].id, "alpha");
    assert_eq!(task.await.unwrap().len(), 1);
}

#[tokio::test]
async fn pagination_uses_only_bounded_cursors_rejects_cycles_and_never_follows_links() {
    let page = json!({"data":[{"id":"alias-1"}],"has_more":true,"last_id":"a&b/c","next":"https://example.test"});
    let (base, task) = mock(vec![
        reply(200, &page),
        reply(200, json!({"data":[{"id":"alias-2"}]})),
    ])
    .await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(result.models.len(), 2);
    assert!(task.await.unwrap()[1].starts_with("GET /models?after=a%26b%2Fc "));
    let (base, task) = mock(vec![reply(200, &page), reply(200, page)]).await;
    assert_eq!(
        discover(&base, Format::OpenAi, None).await,
        Err(DiscoveryError::InvalidList)
    );
    assert_eq!(task.await.unwrap().len(), 2);
}

#[tokio::test]
async fn redirects_and_bad_responses_never_publish_an_untrusted_body_or_key() {
    let cases=[
        ("HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: /collect\r\nContent-Length: 0\r\n\r\n".to_owned(), DiscoveryError::Redirect),
        (reply(401,"secret response"),DiscoveryError::Denied(401)),
        (reply(429,"secret response"),DiscoveryError::Status(429)),
        (reply(200,"not-json secret response"),DiscoveryError::InvalidList),
        (reply(200,"{}"),DiscoveryError::InvalidList),
        (reply(200,json!({"data":[null,{"id":"leak-secret-key"}]})),DiscoveryError::InvalidList),
        ("HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\nConnection: close\r\n\r\n".into(),DiscoveryError::TooLarge),
        (reply(200,json!({"data":vec![json!({"id":"model"});4097]})),DiscoveryError::TooLarge),
    ];
    for (raw, expected) in cases {
        let (base, task) = mock(vec![raw]).await;
        let error = discover(&base, Format::OpenAi, Some("secret-key"))
            .await
            .unwrap_err();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains("secret"));
        assert_eq!(task.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn insecure_remote_and_credential_bearing_base_urls_fail_before_a_request() {
    for raw in [
        "http://example.org",
        "http://127.0.0.1.example.com",
        "https://user:pass@host.example/v1",
        "https://example.org/v1?key=abc",
        "http://localhost/a/../b",
        "http://localhost/v1#test",
        "file:///tmp/model",
        "http://localhost/%2e%2e",
        "http://[::1]:0",
        "http:///localhost",
    ] {
        assert_eq!(
            discover(raw, Format::OpenAi, Some("secret-key")).await,
            Err(DiscoveryError::Endpoint),
            "{raw}"
        );
    }
    assert_eq!(
        discover("http://[::1]:1234", Format::LiteLlm, Some("key\ninjected")).await,
        Err(DiscoveryError::Credential)
    );
}

#[tokio::test]
async fn configured_completion_paths_share_the_preview_and_keep_gateway_aliases() {
    for suffix in ["/org/v1/chat/completions/", "/org/v1/responses", "/org/v1"] {
        let (base, task) = mock(vec![reply(
            200,
            json!({"data":[
                {"id":"~lab/engine:free"}, {"id":"@org/base:2"},
                {"id":"gpt-4o-mini-tts"}, {"id":"vendor/gpt-4o-transcribe"},
                {"id":"audio","object":"audio_generation"}, {"id":"nomic-embed-text"},
                {"id":"m","object":"moderation"}, {"id":"vendor/chat","mode":"chat"}
            ]}),
        )])
        .await;
        let preview = discover(&format!("{base}{suffix}"), Format::OpenAi, None)
            .await
            .unwrap();
        assert_eq!(
            task.await.unwrap()[0].lines().next(),
            Some("GET /org/v1/models HTTP/1.1")
        );
        assert_eq!(preview.omitted, 5);
        assert_eq!(
            preview
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["@org/base:2", "vendor/chat", "~lab/engine:free"]
        );
    }
}

#[tokio::test]
async fn openai_reasoning_effort_parameter_counts_without_overriding_explicit_unsupported() {
    let (base, task) = mock(vec![reply(
        200,
        json!({"data":[
            {"id":"a","supported_parameters":["reasoning_effort"]},
            {"id":"b","supported_parameters":["reasoning_effort"],"supports_reasoning":false},
            {"id":"c","supported_parameters":[]},
            {"id":"d"}
        ]}),
    )])
    .await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(task.await.unwrap().len(), 1);
    assert_eq!(
        result
            .models
            .iter()
            .map(|m| m.reasoning)
            .collect::<Vec<_>>(),
        [Some(true), Some(false), Some(false), None]
    );
    assert!(result.models[0].efforts.is_none());
}

#[tokio::test]
async fn discovery_keeps_language_routes_and_omits_other_catalog_tasks_on_bare_ids() {
    let language = [
        "gpt-6-luna",
        "gpt-audio-mini",
        "gemini-nano-banana-3",
        "mimo-v2-omni-free",
        "minimax-m3",
        "muse-ember-1.0",
        "grok-code",
        "org/code-embedding-aware-v1",
    ];
    let other = [
        "gpt-transcribe",
        "vendor/GROK-VOICE-TRANSCRIBE-2.0",
        "voxtral-small-transcribe-3",
        "gemini-transcribe-1",
        "gemini-3.8-flash-lite-tts",
        "grok-voice-tts-1.0",
        "voxtral-tts-3",
        "kokoro-82m",
        "sonic-3",
        "muse-image-2.0",
        "muse-video-2.0",
        "grok-imagine-image-2.0",
        "grok-imagine-video-1.5-lite",
        "minimax-h3-image",
        "minimax-h3-video",
        "minimax-h3-highspeed",
        "minimax-h3-lite",
        "gemini-omni-1.2-flash",
        "seedream-5.5",
        "seedance-2.5-flash",
        "bge-m3",
        "codestral-embed",
        "cohere-embed-v5-fast",
        "gemini-embedding-001",
        "mistral-embed",
        "qwen3-embedding-8b",
        "voyage-code-4",
        "voyage-4",
        "org/qwen3-embedding-8b:free",
    ];
    let rows = language
        .iter()
        .chain(&other)
        .map(|id| json!({"id":id}))
        .collect::<Vec<_>>();
    let (base, task) = mock(vec![reply(200, json!({"data":rows}))]).await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(task.await.unwrap().len(), 1);
    let visible = result
        .models
        .iter()
        .map(|m| m.id.as_str())
        .collect::<Vec<_>>();
    let mut expected = language;
    expected.sort_unstable();
    assert_eq!(visible, expected);
    assert_eq!(result.omitted, other.len());
}

#[tokio::test]
async fn explicit_chat_routes_override_id_hints_but_cannot_override_nontext_outputs() {
    let rows = json!({"data":[
        {"id":"voice","type":"speech"},
        {"id":"unrelated","object":"video_generation"},
        {"id":"asr","object":"transcription","architecture":{"output_modalities":["text"]}},
        {"id":"direct","output_modalities":["audio"]},
        {"id":"sparse","mode":"responses","modalities":{"output":["image"]}},
        {"id":"mixed","mode":"chat"},
        {"id":"mixed","mode":"chat","architecture":{"output_modalities":["image"]}},
        {"id":"gpt-transcribe","mode":"chat"},
        {"id":"muse-video-2.0","architecture":{"output_modalities":["text","audio"]}},
        {"id":"multimodal","modalities":{"input":["audio","image"],"output":["text"]}},
        {"id":"agent","object":"model","mode":"responses"},
        {"id":"generic","task":"text-to-speech"},
        {"id":"vision","object":"model","input_modalities":["image"],"output_modalities":["text"]},
        {"id":"broken","output_modalities":["text"],"architecture":{"output_modalities":["video"]}}
    ]});
    let (base, task) = mock(vec![reply(200, rows)]).await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(task.await.unwrap().len(), 1);
    assert_eq!(
        result
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        [
            "agent",
            "gpt-transcribe",
            "multimodal",
            "muse-video-2.0",
            "vision"
        ]
    );
    assert_eq!(result.omitted, 9);
}

#[tokio::test]
async fn gateway_discovery_never_infers_chat_from_a_non_chat_deployment_alias() {
    let rows = json!({"data":[
        {"model_name":"balanced","litellm_params":{"model":"vendor/gpt-transcribe"}},
        {"model_name":"balanced","model_info":{"mode":"chat"}},
        {"model_name":"embed","model_info":{"base_model":"qwen3-embedding-8b"}},
        {"model_name":"fast","model_info":{"mode":"responses"},"litellm_params":{"model":"vendor/muse-video-2.0"}},
        {"model_name":"text-route","litellm_params":{"model":"vendor/ordinary"}},
        {"model_name":"images","model_info":{"mode":"chat","output_modalities":["image"]}}
    ]});
    let (base, task) = mock(vec![reply(200, rows)]).await;
    let result = discover(&base, Format::LiteLlm, None).await.unwrap();
    assert_eq!(task.await.unwrap().len(), 1);
    assert_eq!(
        result
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["fast", "text-route"]
    );
    assert_eq!(result.omitted, 4);
}

#[tokio::test]
async fn text_output_from_specialized_deployments_does_not_make_them_chat_models() {
    let mut rows = vec![json!({"id":"usable","type":"language","modalities":{"output":["text"]}})];
    for kind in ["evaluation", "reranking", "realtime", "extraction"] {
        rows.push(
            json!({"id":format!("model-{kind}"),"type":kind,"modalities":{"output":["text"]}}),
        );
    }
    let (base, server) = mock(vec![reply(200, json!({"data":rows}))]).await;
    let result = discover(&base, Format::OpenAi, None).await.unwrap();
    assert_eq!(server.await.unwrap().len(), 1);
    assert_eq!(result.omitted, 4);
    assert_eq!(result.models.len(), 1);
    assert_eq!(result.models[0].id, "usable");
}
