//! Shared model and variant selection for interactive and headless launches.

use opencode_core::provider::ReasoningEffort;

use super::{CliError, ConfigError, ModelCatalog, Runtime};

/// Absence of a variant inherits the user's setting. An explicit `#default`
/// suppresses it for the current invocation.
pub(super) struct Variant(Option<ReasoningEffort>);

/// Apply a validated suffix only after resolving the primary agent. If
/// that agent selected a different model, the requested model's suffix
/// cannot configure it, even when both models support the same effort.
pub(super) fn apply_launch_variant(
    runtime: &mut Runtime,
    agent: Option<&str>,
    requested: Option<&str>,
    variant: Option<Variant>,
) -> Option<(Option<ReasoningEffort>, Option<ReasoningEffort>)> {
    let custom = agent
        .and_then(|name| runtime.custom_primary_agent(name))
        .filter(|custom| custom.model.id != runtime.model.id);
    if let (Some(requested), Some(custom)) = (requested, custom) {
        eprintln!(
            "warning: agent `{}` defines model `{}`, which takes precedence over --model `{}` for this turn",
            super::display::label(&custom.definition.name),
            super::display::label(&custom.model.id),
            super::display::label(requested),
        );
        return None;
    }
    let Variant(effort) = variant?;
    let defaults = (
        runtime.reasoning_effort,
        runtime.loaded.config.reasoning_effort,
    );
    // Explicit #default bypasses the saved choice and config fallback.
    // Only the in-memory launch runtime changes.
    runtime.explicit_variant = true;
    runtime.reasoning_effort = effort;
    runtime.loaded.config.reasoning_effort = effort;
    Some(defaults)
}

pub(super) fn resolve(
    catalog: &ModelCatalog,
    requested: &str,
) -> Result<(String, Option<Variant>), CliError> {
    // A literal catalog ID can contain slashes (e.g. OpenRouter's
    // meta/muse-ember-1.1). Never reinterpret it as a provider switch.
    let (name, suffix) = if catalog.model(requested).is_some() {
        (requested, None)
    } else {
        requested
            .split_once('#')
            .map_or((requested, None), |(name, variant)| (name, Some(variant)))
    };
    let model = catalog
        .model(name)
        .or_else(|| {
            let (provider, id) = name.split_once('/')?;
            catalog
                .models
                .iter()
                .find(|m| m.provider == provider && m.id == id)
        })
        .ok_or_else(|| ConfigError::UnknownModel {
            model: name.to_owned(),
        })?;

    // Sessions store the model ID alone. Reject a duplicate rather than
    // authenticating against one provider and resuming against another.
    if catalog.models.iter().filter(|m| m.id == model.id).count() != 1
        || catalog
            .providers
            .iter()
            .filter(|p| p.id == model.provider)
            .count()
            > 1
    {
        return Err(CliError::Message(
            "Ambiguous --model selection. Use unique model and provider IDs in the catalog.".into(),
        ));
    }
    if let Some(message) = model.retirement_notice() {
        return Err(CliError::Message(message));
    }
    let variant = match suffix {
        None => None,
        Some("default") => Some(Variant(None)),
        Some(raw) => {
            let effort = ReasoningEffort::parse(raw)
                .filter(|effort| raw.trim() == raw && model.reasoning_efforts().contains(effort))
                .ok_or_else(|| CliError::Message(format!(
                    "Unsupported reasoning variant for model `{}`. Use #default for the provider default.", model.id
                )))?;
            Some(Variant(Some(effort)))
        }
    };
    Ok((model.id.clone(), variant))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_model_selection_mentions_an_available_alternative() {
        let catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        for route in ["claude-sonnet-4-5", "anthropic/claude-sonnet-4-5#default"] {
            let message = resolve(&catalog, route).err().expect("retired").to_string();
            assert!(
                message.contains("retired") && message.contains("claude-sonnet-5-5"),
                "{message}"
            );
        }
        assert!(resolve(&catalog, "claude-sonnet-5-5").is_ok());
    }

    #[test]
    fn effort_suffix_uses_the_resolved_bundled_model() {
        let catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        let (name, variant) = resolve(&catalog, "muse-ember-1.1#minimal").unwrap();
        assert_eq!(name, "muse-ember-1.1");
        assert_eq!(variant.unwrap().0, Some(ReasoningEffort::Minimal));
        let (_, persistent) = resolve(&catalog, "gpt-6.3-astra#persistent").unwrap();
        assert_eq!(persistent.unwrap().0, Some(ReasoningEffort::Persistent));
        assert!(resolve(&catalog, "openai/gpt-6.3-astra#persistent").is_err());
        assert!(resolve(&catalog, "gpt-6.3-astra#disabled").is_err());
        assert!(resolve(&catalog, "gpt-6.2-sol#persistent").is_err());
        assert!(resolve(&catalog, "google/gemini-4-carbon#max").is_err());
        assert!(resolve(&catalog, "groq/openai/gpt-oss-120b#max").is_err());
        assert!(resolve(&catalog, "grok-4.20-0309-reasoning#high").is_err());
        let (_, default) = resolve(&catalog, "grok-4.20-0309-reasoning#default").unwrap();
        assert_eq!(default.unwrap().0, None);
        assert!(resolve(&catalog, "gemini-3.5-flash#minimal").is_ok());
    }
}
