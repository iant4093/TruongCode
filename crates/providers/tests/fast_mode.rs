//! Eligibility must agree between the offline catalog and live adapters.
//! No API key, DNS lookup or request to a real provider is needed.

use opencode_core::{CompletionRequest, Provider, ProviderError, ProviderKind, ProviderSpec};
use opencode_providers::{
    anthropic::{AnthropicConfig, AnthropicProvider},
    openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider},
    supports_fast_mode,
};

fn adapter(spec: &ProviderSpec) -> Box<dyn Provider> {
    match spec.kind {
        ProviderKind::Anthropic => Box::new(
            AnthropicProvider::new(AnthropicConfig::new(&spec.base_url, ""))
                .with_provider_id(&spec.id),
        ),
        ProviderKind::OpenAiCompat => Box::new(
            OpenAiCompatProvider::new(OpenAiCompatConfig {
                base_url: spec.base_url.clone(),
                api_key: String::new(),
            })
            .with_provider_id(&spec.id),
        ),
    }
}

fn spec(kind: ProviderKind, id: &str, base_url: &str) -> ProviderSpec {
    ProviderSpec {
        kind,
        id: id.into(),
        base_url: base_url.into(),
        api_key_env: String::new(),
        env_only: false,
        api: None,
        model_aliases: Default::default(),
    }
}

#[test]
fn offline_and_live_fast_checks_require_exact_kind_id_url_and_model() {
    use ProviderKind::{Anthropic, OpenAiCompat};
    let openai = spec(
        OpenAiCompat,
        "openai",
        "https://api.openai.com/v1/responses",
    );
    let anthropic = spec(Anthropic, "anthropic", "https://api.anthropic.com");
    for (direct, model) in [
        (&openai, "gpt-6.3-astra"),
        (&openai, "gpt-6.2-sol"),
        (&openai, "gpt-6.1-terra"),
        (&openai, "gpt-6-luna"),
        (&anthropic, "claude-opus-5-5"),
        (&anthropic, "claude-opus-5-6"),
        (&anthropic, "claude-fable-5-2"),
    ] {
        let check = |route: &ProviderSpec, name: &str, expected| {
            assert_eq!(
                supports_fast_mode(route, name),
                expected,
                "{route:?} {name}"
            );
            assert_eq!(adapter(route).supports_fast_mode(name), expected);
        };
        check(direct, model, true);
        let trailing = spec(direct.kind, &direct.id, &format!("{}/", direct.base_url));
        check(&trailing, model, true);
        for variant in [
            format!("{model}-fast"),
            format!("vendor/{model}"),
            format!("{model} "),
            model.to_ascii_uppercase(),
        ] {
            check(direct, &variant, false);
        }
        let alternate = if direct.kind == Anthropic {
            OpenAiCompat
        } else {
            Anthropic
        };
        check(&spec(alternate, &direct.id, &direct.base_url), model, false);
        check(&spec(direct.kind, "proxy", &direct.base_url), model, false);
        for url in [
            direct.base_url.replace(".com", ".com.example.org"),
            direct.base_url.replace("https://", "http://"),
            direct.base_url.replace("https://", "https://alias@"),
            format!("{}?redirect=proxy", direct.base_url),
            format!("{}#fragment", direct.base_url),
            format!("{}/extra", direct.base_url),
            "https://api.openai.com/v1".into(),
            "https://api.openai.com/v1/chat/completions".into(),
        ] {
            check(&spec(direct.kind, &direct.id, &url), model, false);
        }
    }
    for model in [
        "gpt-4.1",
        "gpt-6-sol",
        "gpt-5.6",
        "claude-opus-5",
        "claude-sonnet-5-5",
        "claude-sonnet-5-6",
        "claude-haiku-5-5",
    ] {
        assert!(!supports_fast_mode(&openai, model));
        assert!(!supports_fast_mode(&anthropic, model));
    }
    assert!(
        !AnthropicProvider::new(AnthropicConfig::new(&anthropic.base_url, ""))
            .supports_fast_mode("claude-fable-5-2")
    );
    assert!(!OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: openai.base_url,
        api_key: String::new()
    })
    .supports_fast_mode("gpt-6.3-astra"));
}

#[tokio::test]
async fn premium_requests_to_custom_routes_fail_before_opening_a_socket() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let root = format!("http://{}", server.local_addr().unwrap());
    for (provider, model) in [
        (
            spec(ProviderKind::Anthropic, "anthropic", &root),
            "claude-fable-5-2",
        ),
        (
            spec(
                ProviderKind::OpenAiCompat,
                "openai",
                &format!("{root}/v1/responses"),
            ),
            "gpt-6.3-astra",
        ),
        (
            spec(
                ProviderKind::OpenAiCompat,
                "openai",
                &format!("{root}/v1/chat/completions"),
            ),
            "gpt-6-luna",
        ),
    ] {
        let request = CompletionRequest {
            model_id: model.into(),
            system_prompt: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: 128,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: Vec::new(),
        };
        let client = adapter(&provider);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.stream_fast(request.clone()),
        )
        .await
        .unwrap();
        assert!(
            matches!(result,Err(ProviderError::Unsupported{message}) if message.contains("Fast mode"))
        );
        let observed = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.stream_observed(
                request,
                true,
                std::sync::Arc::new(|_, _, _| panic!("Unsupported routes cannot schedule a retry")),
            ),
        )
        .await
        .unwrap();
        assert!(
            matches!(observed, Err(ProviderError::Unsupported { message }) if message.contains("Fast mode"))
        );
    }
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
