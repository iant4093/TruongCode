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
    assert_eq!(efforts("gemini-3.5-flash"), [Minimal, Low, Medium, High]);
    assert_eq!(efforts("gemini-4-neon"), [Low, Medium, High, XHigh]);
    assert_eq!(efforts("deepseek-v4-pro"), [Low, High, Max]);
    assert_eq!(efforts("mistral-small-2603"), [High]);
    assert_eq!(efforts("grok-4.3"), [Low, Medium]);
    assert_eq!(efforts("openai/gpt-oss-20b"), [Low, Medium, High]);
    assert!(efforts("grok-4.20-0309-reasoning").is_empty());
    assert!(efforts("gpt-4.1").is_empty());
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
