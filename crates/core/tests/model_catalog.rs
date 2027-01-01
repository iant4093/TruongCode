//! The shipped model catalog must deserialize into the frozen core types.

use opencode_core::model::{ModelCatalog, ProviderKind};

#[test]
fn shipped_model_catalog_parses_and_links_models_to_providers() {
    let source = include_str!("../../../config/models.toml");
    let catalog: ModelCatalog = toml::from_str(source).expect("parse config/models.toml");

    assert!(!catalog.providers.is_empty());
    assert!(!catalog.models.is_empty());
    assert!(catalog
        .providers
        .iter()
        .any(|provider| provider.id == "anthropic" && provider.kind == ProviderKind::Anthropic));
    assert!(catalog
        .providers
        .iter()
        .any(|provider| provider.id == "openai" && provider.kind == ProviderKind::OpenAiCompat));

    for model in &catalog.models {
        assert!(
            catalog.provider(&model.provider).is_some(),
            "model {} references unknown provider {}",
            model.id,
            model.provider
        );
        assert!(model.context_window > 0);
        assert!(model.max_output > 0);
        assert!(model.max_output <= model.context_window);
    }

    let sonnet = catalog.model("claude-sonnet-4-5").expect("sonnet entry");
    assert!(sonnet.supports_caching);
    assert!(sonnet.supports_thinking);
    assert!(sonnet
        .retirement_notice()
        .unwrap()
        .contains("claude-sonnet-5-5"));
    assert!(!catalog
        .selectable_models()
        .any(|model| model.id == sonnet.id));
    for model in &catalog.models {
        if let Some(id) = &model.retired_replacement {
            let replacement = catalog
                .selectable_models()
                .find(|m| m.id == *id)
                .expect("available replacement");
            assert_eq!(replacement.provider, model.provider);
        }
    }
    assert!(catalog.model("claude-haiku-4-5").is_some());
}

#[test]
fn shipped_input_limits_match_only_exact_verified_routes() {
    let catalog: ModelCatalog =
        toml::from_str(include_str!("../../../config/models.toml")).unwrap();
    let rows = [
        ("opencode", "big-pickle", 200_000, 160_000, 32_000),
        ("opencode", "hy4-flash-free", 1_048_576, 983_040, 65_536),
        ("openai", "gpt-6.3-astra", 1_050_000, 922_000, 128_000),
        ("openai", "gpt-6.2-sol", 1_050_000, 922_000, 128_000),
        ("openai", "gpt-6.1-terra", 1_050_000, 922_000, 128_000),
        ("openai", "gpt-6-luna", 1_050_000, 922_000, 128_000),
        ("openai", "gpt-6-sol", 1_050_000, 922_000, 128_000),
        ("openai", "gpt-5.6", 1_050_000, 922_000, 128_000),
        (
            "openrouter",
            "openai/gpt-6.3-astra",
            1_050_000,
            922_000,
            128_000,
        ),
        (
            "vercel",
            "openai/gpt-6.3-astra-fast",
            1_050_000,
            922_000,
            128_000,
        ),
        ("openai", "gpt-5.4-mini", 400_000, 272_000, 128_000),
    ];
    assert_eq!(
        catalog
            .models
            .iter()
            .filter(|m| m.max_input.is_some())
            .count(),
        rows.len()
    );
    for (provider, id, total, input, output) in rows {
        let model = catalog.model(id).unwrap();
        assert_eq!(model.provider, provider);
        assert_eq!(model.max_input.map(|n| n.get()), Some(input));
        assert_eq!(
            (model.context_window, model.input_window(), model.max_output),
            (total, input, output)
        );
        assert!(input < total);
    }
    // Prompt and reply maxima need not add up to the full context.
    let pickle = catalog.model("big-pickle").unwrap();
    assert!(pickle.input_window() + pickle.max_output < pickle.context_window);
}

#[test]
fn shipped_effort_controls_are_distinct_and_model_specific() {
    use opencode_core::provider::ReasoningEffort::*;
    let catalog: ModelCatalog =
        toml::from_str(include_str!("../../../config/models.toml")).unwrap();
    for model in &catalog.models {
        if let Some(levels) = &model.reasoning_efforts {
            assert_eq!(
                &model.reasoning_efforts(),
                levels,
                "duplicate or unordered levels for {}",
                model.id
            );
        }
        assert_eq!(
            model.supports_reasoning_effort(),
            !model.reasoning_efforts().is_empty()
        );
    }
    let efforts = |model: &str| catalog.model(model).unwrap().reasoning_efforts();
    assert_eq!(
        efforts("muse-ember-1.1"),
        [Minimal, Low, Medium, High, XHigh, Max]
    );
    assert_eq!(
        efforts("gpt-6.3-astra"),
        [Low, Medium, High, XHigh, Max, Persistent]
    );
    let persistent = catalog
        .models
        .iter()
        .filter(|m| m.reasoning_efforts().contains(&Persistent))
        .map(|m| m.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(persistent, ["gpt-6.3-astra"]);
    assert_eq!(Persistent.label(), "Persistent");
    assert_eq!(opencode_core::ReasoningEffort::parse("disabled"), None);
    assert_eq!(efforts("gemini-3.5-flash"), [Minimal, Low, Medium, High]);
    assert_eq!(efforts("gpt-5.4-mini"), [Low, Medium, High, XHigh]);
    assert_eq!(efforts("gemini-4-neon"), [Low, Medium, High, XHigh]);
    assert_eq!(efforts("deepseek-v4-pro"), [Low, High, Max]);
    assert_eq!(efforts("mistral-small-2603"), [High]);
    assert_eq!(efforts("grok-4.3"), [Low, Medium]);
    assert_eq!(efforts("openai/gpt-oss-20b"), [Low, Medium, High]);
    assert!(efforts("grok-4.20-0309-reasoning").is_empty());
    assert!(efforts("gpt-4.1").is_empty());
}

#[tokio::test]
async fn bundled_gateway_requests_respect_output_caps_and_preserve_provider_defaults() {
    use opencode_core::agent::{AgentRunner, AgentRunnerConfig, InMemoryMessageStore};
    use opencode_core::provider::{
        CompletionRequest, Provider, ProviderError, ProviderStream, StreamChunk,
    };
    use opencode_core::ReasoningEffort::{High, Max, Minimal};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Capture(Mutex<Vec<CompletionRequest>>);
    #[async_trait::async_trait]
    impl Provider for Capture {
        fn name(&self) -> &str {
            "openai_compat"
        }

        async fn stream(
            &self,
            request: CompletionRequest,
        ) -> Result<ProviderStream, ProviderError> {
            self.0.lock().unwrap().push(request);
            Ok(Box::pin(futures::stream::iter([
                Ok(StreamChunk::TextDelta("ok".into())),
                Ok(StreamChunk::Done {
                    stop_reason: "stop".into(),
                }),
            ])))
        }
    }

    let catalog: ModelCatalog =
        toml::from_str(include_str!("../../../config/models.toml")).unwrap();
    for (id, cap, effort) in [
        ("openrouter/free", 8_000, None),
        ("ministral-8b-2512", 256_000, None),
        ("z-ai/glm-5.3:free", 131_072, None),
        ("z-ai/glm-5.3:free", 131_072, Some(High)),
        ("deepseek/deepseek-v4.1-flash-1214", 256_000, Some(Max)),
        (
            "accounts/fireworks/models/inkling-2-small",
            256_000,
            Some(Minimal),
        ),
    ] {
        let model = catalog.model(id).unwrap();
        assert!(effort.is_none_or(|level| model.reasoning_efforts().contains(&level)));
        let provider = Arc::new(Capture::default());
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                uuid::Uuid::from_u128(42),
                provider.clone(),
                model.clone(),
                "Test",
                Arc::new(InMemoryMessageStore::new()),
            )
            .with_temperature(Some(0.5))
            .with_reasoning_effort(effort),
        );
        runner.run_turn("Reply briefly.").await.unwrap();
        let requests = provider.0.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].model_id, id);
        assert_eq!(requests[0].max_tokens, cap, "{id}");
        assert_eq!(requests[0].reasoning_effort, effort);
        assert_eq!(
            requests[0].temperature,
            (!model.supports_thinking).then_some(0.5)
        );
    }
}

#[test]
fn catalog_effort_lists_preserve_explicit_defaults_and_custom_models() {
    use opencode_core::provider::ReasoningEffort::*;
    let legacy = r#"id = "test"
provider = "custom"
context_window = 1000
max_output = 300
supports_thinking = true
"#;
    let parse =
        |suffix: &str| toml::from_str::<opencode_core::ModelSpec>(&format!("{legacy}{suffix}"));
    let model = parse("").unwrap();
    assert_eq!(model.reasoning_efforts(), [Low, Medium, High, XHigh, Max]);
    assert!(!toml::to_string(&model)
        .unwrap()
        .contains("reasoning_efforts"));
    let default = parse("reasoning_efforts = []").unwrap();
    assert!(!default.supports_reasoning_effort());
    assert!(default.reasoning_efforts().is_empty());
    assert!(toml::to_string(&default)
        .unwrap()
        .contains("reasoning_efforts = []"));
    let declared = parse(r#"reasoning_efforts = ["high", "minimal", "x_high", "high"]"#).unwrap();
    assert_eq!(declared.reasoning_efforts(), [Minimal, High, XHigh]);
    assert!(parse(r#"reasoning_efforts = ["guess"]"#).is_err());
}

#[test]
fn route_media_constraints_are_specific_to_verified_inputs() {
    use opencode_core::PdfInput;
    let catalog: ModelCatalog =
        toml::from_str(include_str!("../../../config/models.toml")).unwrap();
    let entries: Vec<_> = catalog
        .models
        .iter()
        .filter_map(|model| model.input_media.as_ref())
        .collect();
    assert_eq!(entries.len(), 91);
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.images.as_ref().is_some_and(|types| types.is_empty()))
            .count(),
        7
    );
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.pdf == Some(PdfInput::Unsupported))
            .count(),
        9
    );
    let route = |id: &str| catalog.model(id).unwrap().input_media.as_ref().unwrap();
    let text = route("deepseek-v4-pro");
    assert!(!text.permits_image("image/png"));
    assert_eq!(text.pdf, Some(PdfInput::Unsupported));
    assert!(route("deepseek-v4-flash").permits_image("image/png"));
    assert_eq!(route("qwen/qwen3.8-27b").max_images.unwrap().get(), 3);
    assert!(route("inkling-2-small").permits_image("image/jpeg"));
    assert!(!route("inkling-2-small").permits_image("image/gif"));
    let fireworks = route("accounts/fireworks/models/inkling-2-small");
    assert!(fireworks.permits_image("image/gif"));
    assert!(!fireworks.permits_image("image/webp"));
    assert_eq!(fireworks.max_encoded_image_bytes.unwrap().get(), 9_999_999);
    assert_eq!(route("openrouter/free").pdf, Some(PdfInput::Gateway));
    let mini = route("gpt-5.4-mini");
    assert_eq!(mini.pdf, Some(PdfInput::Native));
    assert_eq!(mini.images.as_ref().unwrap().len(), 4);
    for mime in ["image/jpeg", "image/png", "image/gif", "image/webp"] {
        assert!(mini.permits_image(mime));
    }
    assert!(!mini.permits_recording("audio/wav"));
    assert!(!mini.permits_recording("video/mp4"));
    let ministral = route("ministral-8b-2512");
    assert_eq!(ministral.pdf, Some(PdfInput::Parsed));
    assert_eq!(ministral.images.as_ref().unwrap().len(), 4);
    for mime in ["image/jpeg", "image/png", "image/gif", "image/webp"] {
        assert!(ministral.permits_image(mime));
    }
    assert!(!ministral.permits_recording("audio/wav"));
    assert!(!ministral.permits_recording("video/mp4"));
    assert_eq!(route("claude-fable-5-2").pdf, Some(PdfInput::Native));
    for id in ["claude-opus-5-6", "claude-sonnet-5-6"] {
        assert_eq!(route(id).pdf, Some(PdfInput::Native));
        for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
            assert!(route(id).permits_image(mime));
        }
    }
    assert!(catalog.model("big-pickle").unwrap().input_media.is_none());
}

#[test]
fn custom_media_rules_round_trip_and_reject_unknown_formats_or_zero_limits() {
    use opencode_core::{ImageInput, InputMedia, PdfInput};
    let media = toml::from_str::<InputMedia>(
        r#"images = ["image/jpeg", "image/png", "image/png"]
pdf = "parsed"
max_images = 2"#,
    )
    .unwrap();
    assert_eq!(media.images.as_ref().unwrap().len(), 2);
    assert_eq!(media.pdf, Some(PdfInput::Parsed));
    assert!(media.permits_image(ImageInput::Png.mime()));
    assert!(!media.permits_image(ImageInput::Webp.mime()));
    let text = toml::to_string(&media).unwrap();
    assert_eq!(toml::from_str::<InputMedia>(&text).unwrap(), media);
    assert!(!text.contains("max_encoded_image_bytes"));
    for malformed in [
        "max_images = 0",
        "max_encoded_image_bytes = 0",
        r#"images = ["image/svg+xml"]"#,
        r#"pdf = "upload""#,
        "unverified_flag = 1",
    ] {
        assert!(
            toml::from_str::<InputMedia>(malformed).is_err(),
            "{malformed}"
        );
    }
    let legacy: InputMedia = toml::from_str("").unwrap();
    assert!(legacy.permits_image("image/jpeg"));
    assert_eq!(legacy.pdf, None);
}

#[test]
fn choices_match_exact_first_declarations_even_when_the_first_is_retired() {
    let source = include_str!("../../../config/models.toml");
    let mut catalog: ModelCatalog = toml::from_str(source).unwrap();
    let a = catalog.model("claude-sonnet-4-5").unwrap().clone();
    let b = catalog.model("gpt-4.1").unwrap().clone();
    assert!(a.retired_replacement.is_some());
    let mut live = a.clone();
    live.retired_replacement = None;
    live.provider = b.provider.clone();
    let mut decoy = b.clone();
    decoy.provider = a.provider.clone();
    let mut upper = b.clone();
    upper.id = upper.id.to_ascii_uppercase();
    catalog.models = vec![a.clone(), b.clone(), decoy, live, upper.clone()];
    let selected = catalog.selectable_models().collect::<Vec<_>>();
    assert_eq!(selected, [&b, &upper]);
    for choice in selected {
        assert!(std::ptr::eq(catalog.model(&choice.id).unwrap(), choice));
    }
    assert_eq!(catalog.model(&a.id), Some(&a));
    assert_eq!(catalog.models.len(), 5);
}

#[test]
fn router_base_rates_and_serving_limits_stay_bound_to_their_own_routes() {
    let catalog: ModelCatalog =
        toml::from_str(include_str!("../../../config/models.toml")).unwrap();
    for (provider, id, context, output, input_price, output_price) in [
        (
            "openrouter",
            "deepseek/deepseek-v4.1-flash-1214",
            1_048_576,
            393_216,
            0.3,
            1.2,
        ),
        (
            "openrouter",
            "qwen/qwen4-35b-a3b",
            1_048_576,
            65_536,
            0.06,
            0.36,
        ),
        (
            "openrouter",
            "moonshotai/kimi-k3.1-pro",
            1_048_576,
            943_718,
            0.3,
            8.0,
        ),
        // Use the lower serving provider limit when the router advertises more.
        (
            "openrouter",
            "minimax/minimax-m4",
            1_000_000,
            524_288,
            0.8,
            3.1,
        ),
        (
            "vercel",
            "google/gemini-4-neon-fast",
            1_048_576,
            65_536,
            6.0,
            30.0,
        ),
        (
            "vercel",
            "alibaba/qwen4-35b-a3b",
            1_048_576,
            262_144,
            0.06,
            0.36,
        ),
        (
            "fireworks",
            "accounts/fireworks/models/qwen4-max",
            1_048_573,
            262_144,
            1.5,
            4.5,
        ),
    ] {
        let row = catalog.model(id).unwrap();
        assert_eq!(row.provider, provider, "{id}");
        assert_eq!(
            (row.context_window, row.max_output),
            (context, output),
            "{id}"
        );
        assert_eq!(
            (row.input_cost_per_mtok, row.output_cost_per_mtok),
            (input_price, output_price),
            "{id}"
        );
    }
}
