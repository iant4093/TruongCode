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
    assert!(catalog.model("claude-haiku-4-5").is_some());
}
