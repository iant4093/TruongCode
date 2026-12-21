//! Classification is a separate paid request. Never infer support from
//! protocol compatibility or send another provider's credentials.

use std::sync::Arc;

use opencode_core::model::{ModelCatalog, ModelSpec, ProviderKind};
use opencode_core::tool::Tool;
use opencode_integrations::config::LoadedConfig;
use opencode_tools::classify::ClassifyTool;

pub(super) const PROVIDER: &str = "openai";
pub(super) const DECISION_MODEL: &str = "gpt-6-luna";

pub(super) fn tool(loaded: &LoadedConfig, active: &ModelSpec) -> Option<Arc<dyn Tool>> {
    resolve(
        loaded.config.openai_decisions,
        &loaded.catalog,
        active,
        || loaded.resolve_api_key_for_provider(PROVIDER).ok(),
    )
}

fn resolve(
    enabled: bool,
    catalog: &ModelCatalog,
    active: &ModelSpec,
    key: impl FnOnce() -> Option<String>,
) -> Option<Arc<dyn Tool>> {
    if !enabled || active.provider != PROVIDER || active.retired_replacement.is_some() {
        return None;
    }
    let mut routes = catalog
        .providers
        .iter()
        .filter(|route| route.id == PROVIDER);
    let route = routes.next()?;
    if routes.next().is_some()
        || route.kind != ProviderKind::OpenAiCompat
        || route.api_key_env != "OPENAI_API_KEY"
        || !matches!(
            route.base_url.strip_suffix('/').unwrap_or(&route.base_url),
            "https://api.openai.com/v1/responses"
                | "https://api.openai.com/v1"
                | "https://api.openai.com/v1/chat/completions"
        )
    {
        return None;
    }
    for id in [active.id.as_str(), DECISION_MODEL] {
        let mut matching = catalog.models.iter().filter(|model| model.id == id);
        let model = matching.next()?;
        if matching.next().is_some()
            || model.provider != PROVIDER
            || model.retired_replacement.is_some()
        {
            return None;
        }
    }
    let key = key()?;
    if key.trim().is_empty() {
        return None;
    }
    Some(Arc::new(ClassifyTool::new(key)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_integrations::config::load_model_catalog;

    fn forbidden() -> Option<String> {
        panic!("Ineligible routes must not resolve credentials")
    }

    #[test]
    fn direct_active_route_with_a_key_is_required() {
        let catalog = load_model_catalog(None).unwrap();
        let active = catalog.model("gpt-6.3-astra").unwrap();
        let other = catalog.model("claude-haiku-5-5").unwrap();
        assert!(resolve(false, &catalog, active, forbidden).is_none());
        assert!(resolve(true, &catalog, other, forbidden).is_none());
        assert!(resolve(true, &catalog, active, || None).is_none());
        assert!(resolve(true, &catalog, active, || Some("   ".into())).is_none());
        let tool = resolve(true, &catalog, active, || Some("fixture".into())).unwrap();
        assert_eq!(tool.name(), "classify");
        assert!(tool.is_read_only());
        assert!(!tool.definition().description.contains("fixture"));
    }

    #[test]
    fn ambiguous_custom_or_retired_models_never_look_up_a_key() {
        let catalog = load_model_catalog(None).unwrap();
        let active = catalog.model("gpt-6.3-astra").unwrap();
        let mut altered = catalog.clone();
        let idx = altered
            .providers
            .iter()
            .position(|entry| entry.id == PROVIDER)
            .unwrap();
        for url in [
            "http://api.openai.com/v1",
            "https://api.openai.com.invalid/v1",
            "https://api.openai.com/v1?proxy",
            "https://user@api.openai.com/v1",
            "https://proxy.test/v1/responses",
        ] {
            altered.providers[idx].base_url = url.into();
            assert!(resolve(true, &altered, active, forbidden).is_none());
        }
        altered.providers[idx] = catalog.providers[idx].clone();
        altered.providers[idx].api_key_env = "CUSTOM_KEY".into();
        assert!(resolve(true, &altered, active, forbidden).is_none());
        altered.providers[idx] = catalog.providers[idx].clone();
        altered.providers.push(catalog.providers[idx].clone());
        assert!(resolve(true, &altered, active, forbidden).is_none());
        let mut altered = catalog.clone();
        altered
            .models
            .push(catalog.model(DECISION_MODEL).unwrap().clone());
        assert!(resolve(true, &altered, active, forbidden).is_none());
        altered.models.retain(|model| model.id != DECISION_MODEL);
        assert!(resolve(true, &altered, active, forbidden).is_none());
        let mut luna = catalog.model(DECISION_MODEL).unwrap().clone();
        luna.retired_replacement = Some("other".into());
        altered.models.push(luna);
        assert!(resolve(true, &altered, active, forbidden).is_none());
    }
}
