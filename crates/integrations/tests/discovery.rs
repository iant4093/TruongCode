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

fn reply(status: u16, body: impl ToString) -> String {
    let body = body.to_string();
    format!("HTTP/1.1 {status} Status\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{body}",body.len())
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
